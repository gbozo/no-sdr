//! Batch 15 of the native rtl_433 device port: Acurite fridge sensors,
//! Baldr/Bresser/Companion/Ecowitt/Eurochron thermometers.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

/// Acurite 609TXC (OOK_PULSE_PPM).
pub fn acurite_th(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for row in &bb.rows {
        if row.bits != 40 {
            continue;
        }
        let b = row_bytes(row, 5);
        let checksum = b[0].wrapping_add(b[1]).wrapping_add(b[2]).wrapping_add(b[3]);
        if checksum == 0 || checksum != b[4] {
            continue;
        }
        let raw = (((u16::from(b[1] & 0x0F)) << 8) | u16::from(b[2])) as i16;
        let temp_c = f64::from(raw) * 0.1;
        let status = b[1] >> 4;
        let humidity = b[3];
        if humidity > 100 {
            continue;
        }
        out.push(
            make("Acurite-609TXC")
                .device(b[0].to_string())
                .extra("battery_ok", bool_int(status & 0x8 == 0))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .extra("status", status.to_string())
                .extra("mic", "CHECKSUM")
                .raw(&b),
        );
    }
    out
}

/// Acurite 986 refrigerator/freezer thermometer (OOK_PULSE_PPM).
pub fn acurite_986(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for row in &bb.rows {
        if !(39..=43).contains(&row.bits) {
            continue;
        }
        let b = row_bytes(row, 5);
        if (b[0] == 0xFF && b[1] == 0xFF && b[2] == 0xFF)
            || (b[0] == 0 && b[1] == 0 && b[2] == 0)
        {
            continue;
        }
        let br: Vec<u8> = b.iter().map(|v| reverse8(*v)).collect();
        let temp_f = br[0] as i8;
        let sensor_id = (u16::from(br[1]) << 8) + u16::from(br[2]);
        let mut status = br[3];
        let sensor_num = (status & 1) + 1;
        status >>= 1;
        let battery_low = status & 1 == 1;
        let crc = br[4];
        let crcc = crc8le(0x07, 0, &br[..4]);
        if crcc != crc && crcc != (crc | 0x80) {
            continue;
        }
        let temp_f = if temp_f < 0 {
            -((temp_f as i16) & 0x7F)
        } else {
            i16::from(temp_f)
        };
        let channel = if sensor_num == 2 { "2F" } else { "1R" };
        out.push(
            make("Acurite-986")
                .device(sensor_id.to_string())
                .extra("channel", channel)
                .extra("battery_ok", bool_int(!battery_low))
                .extra("temperature_F", format!("{temp_f}"))
                .extra("status", status.to_string())
                .extra("mic", "CRC")
                .raw(&br),
        );
    }
    out
}

/// Acurite/Chaney 985 refrigerator/freezer thermometer (OOK_PULSE_PPM).
pub fn acurite_985(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for row in &bb.rows {
        if !(55..=59).contains(&row.bits) {
            continue;
        }
        let b = row_bytes(row, 7);
        if b[2] == 0 && b[3] == 0 && b[4] == 0 && b[5] == 0 && b[6] == 0 {
            continue;
        }
        let br: Vec<u8> = b.iter().map(|v| reverse8(*v)).collect();
        let temp_f_raw = br[2] as i8;
        let sensor_id = (u16::from(br[3]) << 8) | u16::from(br[4]);
        let status = br[5];
        let sensor_num = (status & 1) + 1;
        let battery_low = if sensor_num == 2 {
            status & 0x04 != 0
        } else {
            status & 0x02 != 0
        };
        let crc = br[6];
        let crcc = crc8le(0x07, 0, &br[2..6]);
        if crcc != crc && crcc != (crc | 0x80) {
            continue;
        }
        let temp_f = if temp_f_raw < 0 {
            -((temp_f_raw as i16) & 0x7F)
        } else {
            i16::from(temp_f_raw)
        };
        if temp_f < -40 || temp_f > 104 {
            if temp_f != -127 && temp_f != 127 {
                continue;
            }
        }
        let channel = if sensor_num == 2 { "2F" } else { "1R" };
        out.push(
            make("Acurite-985")
                .device(sensor_id.to_string())
                .extra("channel", channel)
                .extra("battery_ok", bool_int(!battery_low))
                .extra("temperature_F", temp_f.to_string())
                .extra("status", status.to_string())
                .extra("mic", "CRC")
                .raw(&br),
        );
    }
    out
}

/// Acurite 590TX temperature with optional humidity (OOK_PULSE_PPM).
pub fn acurite_590tx(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 25) else {
        return Vec::new();
    };
    if row.bits > 25 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[4] != 0 {
        return Vec::new();
    }
    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }
    let mut parity = b[0];
    parity = (parity >> 4) ^ (parity & 0x0F);
    parity = (parity >> 2) ^ (parity & 0x03);
    parity ^= b[1] >> 6;
    parity = (parity >> 1) ^ (parity & 1);
    if parity == 0 {
        return Vec::new();
    }
    let sensor_id = b[0] & 0xFE;
    let battery_ok = b[0] & 1;
    let channel = (b[1] >> 4) & 0x03;
    let raw = (((u16::from(b[1] & 0x0F)) << 8) | u16::from(b[2])) as i16;
    let humidity = if (0..=100).contains(&raw) {
        Some(raw)
    } else {
        None
    };
    let mut d = make("Acurite-590TX")
        .device(sensor_id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery_ok != 0))
        .extra("mic", "PARITY")
        .raw(&b);
    if let Some(h) = humidity {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(h));
    } else {
        d = d.reading(IsmQuantity::TempC, (f64::from(raw) - 50.0) * 0.1);
    }
    vec![d]
}

/// Baldr E0666TH thermo-hygrometer (OOK_PULSE_PPM).
pub fn baldr_therm(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 8, 64) else {
        return Vec::new();
    };
    if row.bits > 65 {
        return Vec::new();
    }
    let b = row_bytes(row, 8);
    if b[1] & 0x40 != 0
        || b[3] & 0xF0 != 0xF0
        || b[4] & 0x0F != 0
        || b[5] != 0
        || b[6] & 0xF7 != 0
    {
        return Vec::new();
    }
    let id = (u16::from(b[0]) << 8) | u16::from(b[7]);
    let battery = b[1] & 0x80;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let raw = (((u16::from(b[1])) << 8) | u16::from(b[2])) as i16;
    let temp_c = f64::from(raw) * 0.1;
    let humidity = (u16::from(b[3]) << 4) | u16::from(b[4] >> 4);
    let startup = b[6] & 0x08;
    vec![make("Baldr-E0666TH")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery != 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("startup", bool_int(startup != 0))
        .raw(&b)]
}

/// Bresser / Explore Scientific ST1005H (OOK_PULSE_PPM).
pub fn bresser_st1005h(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 38) else {
        return Vec::new();
    };
    if row.bits > 38 || row.get_bit(0) != 0 {
        return Vec::new();
    }
    let mut msg = get_bytes(row, 1, 4);
    msg[3] &= 0xFE;
    let b = row_bytes(row, 5);
    let chk = b[4] >> 2;
    let sum = add_nibbles(&msg);
    if sum == 0 || chk != ((sum & 0x3F) as u8) {
        return Vec::new();
    }
    let id = msg[0];
    let battery_low = msg[1] >> 7;
    let button = (msg[1] >> 6) & 1;
    let channel = ((msg[1] >> 4) & 3) + 1;
    let raw = (((u16::from(msg[1] & 0x0F)) << 8) | u16::from(msg[2])) as i16;
    let temp_c = f64::from(raw) * 0.1;
    let humidity = msg[3] >> 1;
    if channel >= 4 || humidity > 110 || !(-30.0..=160.0).contains(&temp_c) {
        return Vec::new();
    }
    vec![make("Bresser-ST1005H")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .extra("button", button.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CHECKSUM")
        .raw(&msg)]
}

/// Companion WTR001 (OOK_PULSE_PWM, inverted line code).
pub fn companion_wtr001(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 14) else {
        return Vec::new();
    };
    if row.bits != 14 {
        return Vec::new();
    }
    let mut b = row_bytes(row, 2);
    b[0] = !b[0];
    b[1] = !b[1] & 0xFC;
    if b[0] & 0x04 == 0x04 {
        return Vec::new();
    }
    if parity_bytes(&b) == 0 {
        return Vec::new();
    }
    let mut tenth = reverse8(b[0] & 0xF8);
    if !(0x0A..=0x13).contains(&tenth) {
        return Vec::new();
    }
    tenth -= 0x0A;
    let whole = reverse8(b[1] & 0xF0) | (reverse8(b[0] & 0x03) >> 2) | ((b[1] & 0x08) << 3);
    if !(11..=111).contains(&whole) {
        return Vec::new();
    }
    let temperature = (f64::from(whole) + f64::from(tenth) * 0.1) - 41.0;
    vec![make("Companion-WTR001")
        .reading(IsmQuantity::TempC, temperature)
        .extra("mic", "PARITY")
        .raw(&b)]
}

/// Eurochron EFTH-800 (OOK_PULSE_PWM, inverted; optional DCF77 clock packet).
pub fn eurochron_efth800(bb: &BitBuffer) -> Vec<Decoded> {
    let mut inverted = bb.rows.clone();
    for row in &mut inverted {
        row.invert();
    }
    let ibb = BitBuffer { rows: inverted };

    let mut clock = None;
    if let Some(idx) = ibb.find_repeated_row(2, 65) {
        let b = row_bytes(&ibb.rows[idx], 8);
        let crc_ok = crc8(0x31, 0, &b) == 0;
        if crc_ok {
            let hour = b[2] & 0x1F;
            let minute = b[3] & 0x3F;
            let second = b[4] & 0x3F;
            let year = b[5] >> 1;
            let day = ((b[5] & 0x01) << 4) | ((b[6] & 0xF0) >> 4);
            let month = b[6] & 0x0F;
            clock = Some(format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
                year as u16 + 2000,
                month,
                day,
                hour,
                minute,
                second
            ));
        }
    }

    let filtered: Vec<BitRow> = ibb.rows.iter().filter(|r| r.bits <= 49).cloned().collect();
    let fbb = BitBuffer { rows: filtered };
    let Some(idx) = fbb.find_repeated_row(2, 48) else {
        return Vec::new();
    };
    let row = &fbb.rows[idx];
    if row.bits > 49 {
        return Vec::new();
    }
    let b = row_bytes(row, 6);
    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[4] == 0 {
        return Vec::new();
    }
    if crc8(0x31, 0, &b) != 0 {
        return Vec::new();
    }
    let channel = (b[0] & 0x70) >> 4;
    let id = (u16::from(b[0] & 0x0F) << 8) | u16::from(b[1]);
    let battery_low = b[2] >> 7;
    let raw = (((u16::from(b[2] & 0x3F)) << 10) | (u16::from(b[3] & 0xF0) << 2)) as i16;
    let temp_c = f64::from(raw) * 0.1;
    let humidity = (b[4] >> 4) * 10 + (b[4] & 0x0F);
    let mut d = make("Eurochron-EFTH800")
        .device(id.to_string())
        .extra("channel", (channel + 1).to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b);
    if let Some(clock) = clock {
        d = d.extra("radio_clock", clock);
    }
    vec![d]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(1000.0, 2000.0, 3000.0, 10000.0)
            },
            acurite_th,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 180.0,
                ..OokSpec::ppm(520.0, 880.0, 1280.0, 4000.0)
            },
            acurite_986,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 2996.0,
                tolerance_us: 274.0,
                ..OokSpec::ppm(556.0, 1104.0, 4000.0, 7636.0)
            },
            acurite_985,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(500.0, 1500.0, 2000.0, 3500.0)
            },
            acurite_590tx,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(1000.0, 2000.0, 3000.0, 5000.0)
            },
            baldr_therm,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2500.0, 4500.0, 4500.0, 10000.0)
            },
            bresser_st1005h,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 1464.0,
                tolerance_us: 366.0,
                ..OokSpec::pwm(732.0, 2196.0, 4000.0, 8000.0)
            },
            companion_wtr001,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 750.0,
                tolerance_us: 125.0,
                ..OokSpec::pwm(250.0, 500.0, 900.0, 5500.0)
            },
            eurochron_efth800,
        ),
    ]
}
