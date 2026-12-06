//! Batch 2 of the native rtl_433 device port.
//!
//! These are the `abmt` … `brennenstuhl_rcs_2044` decoders from the upstream
//! device list. Each function follows the corresponding `src/devices/*.c`
//! callback closely; the section comments name the upstream file. Disabled
//! upstream devices are ported too, since the registry does not model the
//! `.disabled` flag.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

/// The C decoders report boolean fields as `DATA_INT` 0/1.
fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

// ---------------------------------------------------------------------------
// abmt.c — Amazon Basics meat thermometer
// ---------------------------------------------------------------------------
pub fn abmt(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC_PATTERN_START_OFF: usize = 72;

    let Some(row) = repeated_row(bb, 4, 90) else {
        return Vec::new();
    };
    if row.bits > 120 {
        return Vec::new();
    }
    let Some(bitpos) = row.find_pattern(&[0x55, 0xAA, 0xAA], 24) else {
        return Vec::new();
    };
    if bitpos < SYNC_PATTERN_START_OFF {
        return Vec::new();
    }

    let mut packet = manchester_decode(row, bitpos - SYNC_PATTERN_START_OFF, 48);
    packet.invert();

    let b = row_bytes(&packet, 5);
    let id = b[0];
    let temp = f64::from(bcd(b[3])) * 10.0 + f64::from(bcd(b[4] >> 4));

    vec![make("Basics-Meat")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp)
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// alecto.c — AlectoV1 weather sensor (Alecto WS3500/WS4500, Ventus W155)
// ---------------------------------------------------------------------------
fn alecto_checksum(b: &[u8]) -> bool {
    if b.len() < 5 {
        return false;
    }
    let mut csum: i32 = 0;
    for &v in &b[..4] {
        let tmp = reverse8(v);
        csum += i32::from(tmp & 0x0f) + i32::from((tmp & 0xf0) >> 4);
    }
    csum = if (b[1] & 0x7f) == 0x6c {
        csum + 0x7
    } else {
        0xf - csum
    };
    let csum = reverse8(((csum & 0xf) as u8) << 4);
    csum == (b[4] >> 4)
}

pub fn alectov1(bb: &BitBuffer) -> Vec<Decoded> {
    // The upstream callback indexes rows 1 through 6 unconditionally.
    if bb.rows.len() < 7 {
        return Vec::new();
    }
    let row = &bb.rows[1];
    if row.bits != 36 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    let b5 = row_bytes(&bb.rows[5], 5);

    if b[0] != b5[0]
        || get_byte(&bb.rows[2], 0) != get_byte(&bb.rows[6], 0)
        || (b[4] & 0x0f) != 0
        || (b5[4] & 0x0f) != 0
        || b5[0] == 0
        || b5[1] == 0
    {
        return Vec::new();
    }
    if !alecto_checksum(&b) || !alecto_checksum(&b5) {
        return Vec::new();
    }

    let battery_ok = (b[1] & 0x80) == 0;
    let msg_type = (b[1] & 0x60) >> 5;
    let msg_rain = (b[1] & 0x0f) == 0x0c;
    let channel = (b[0] & 0x0c) >> 2;
    let sensor_id = reverse8(b[0]);

    if msg_type == 0x3 {
        if !msg_rain {
            // Wind speed or wind direction/gust sensor.
            let skip = if (b[1] & 0x0e) == 0x08 && b[2] == 0 {
                0usize
            } else if (b[1] & 0x0e) == 0x0e {
                4usize
            } else {
                return Vec::new();
            };
            if bb.rows.len() <= 5 + skip {
                return Vec::new();
            }
            let speed = f64::from(reverse8(get_byte(&bb.rows[1 + skip], 3)));
            let gust = f64::from(reverse8(get_byte(&bb.rows[5 + skip], 3)));
            let direction = (i32::from(reverse8(get_byte(&bb.rows[5 + skip], 2))) << 1)
                | i32::from(get_byte(&bb.rows[5 + skip], 1) & 0x01);

            return vec![make("AlectoV1-Wind")
                .device(sensor_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_ok))
                .reading(IsmQuantity::WindAvgMs, speed * 0.2)
                .reading(IsmQuantity::WindGustMs, gust * 0.2)
                .reading(IsmQuantity::WindDirDeg, f64::from(direction))
                .extra("mic", "CHECKSUM")
                .raw(&b)];
        }

        let rain = f64::from((u16::from(reverse8(b[3])) << 8) | u16::from(reverse8(b[2]))) * 0.25;
        return vec![make("AlectoV1-Rain")
            .device(sensor_id.to_string())
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(battery_ok))
            .reading(IsmQuantity::RainMm, rain)
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }

    // Temperature/humidity: the same first byte has to repeat across the rows.
    if get_byte(&bb.rows[2], 0) == get_byte(&bb.rows[3], 0)
        && get_byte(&bb.rows[3], 0) == get_byte(&bb.rows[4], 0)
        && get_byte(&bb.rows[4], 0) == get_byte(&bb.rows[5], 0)
        && get_byte(&bb.rows[5], 0) == get_byte(&bb.rows[6], 0)
        && (get_byte(&bb.rows[3], 4) & 0x0f) == 0
        && (get_byte(&bb.rows[5], 4) & 0x0f) == 0
    {
        let temp_raw =
            ((u16::from(reverse8(b[1]) & 0xf0)) | (u16::from(reverse8(b[2])) << 8)) as i16;
        let temp_c = f64::from(temp_raw >> 4) * 0.1;
        let humidity = bcd(reverse8(b[3]));
        if humidity > 100 {
            return Vec::new();
        }

        return vec![make("AlectoV1-Temperature")
            .device(sensor_id.to_string())
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(battery_ok))
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// ambientweather_tx8300.c — Ambient Weather TX-8300 / TFA 30.3211.02
// ---------------------------------------------------------------------------
fn tx8300_chk(b: &[u8]) -> u8 {
    let mut x = 0u16;
    let mut y = 0u16;
    for &v in &b[..4] {
        x += u16::from(v & 0x0f) + u16::from((v & 0xf0) >> 4);
        y += u16::from(v & 0x05) + u16::from((v & 0x50) >> 4);
    }
    let c0 = (!(x & 0x0f)) & 0x0f;
    let c1 = (!(y & 0x0f)) & 0x0f;
    ((c0 << 4) | c1) as u8
}

pub fn ambientweather_tx8300(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 74 {
        return Vec::new();
    }

    // Drop the 2-bit preamble, then take the 72 data bits.
    let mut b = get_bytes(row, 2, 9);
    for v in &mut b[4..8] {
        *v ^= 0xff;
    }
    b[0] = (b[0] & 0x7f) | (b[4] & 0x80);

    if b[0] != b[4] || b[1] != b[5] || b[2] != b[6] || b[3] != b[7] {
        return Vec::new();
    }
    if (tx8300_chk(&b) ^ b[8]) != 0 {
        return Vec::new();
    }

    let temp = f64::from(b[2] & 0x0f) * 10.0
        + f64::from((b[3] & 0xf0) >> 4)
        + f64::from(b[3] & 0x0f) * 0.1;
    let channel = (b[1] & 0x30) >> 4;
    let battery_low = (b[1] & 0xc0) >> 6;
    let minus = (b[1] & 0x08) >> 3;
    let sensor_id = (u16::from(b[1] & 0x07) << 4) | u16::from((b[2] & 0xf0) >> 4);
    let temp_c = if minus == 1 { -temp } else { temp };

    let mut humidity = i32::from((b[0] & 0xf0) >> 4) * 10 + i32::from(b[0] & 0x0f);
    if ((b[0] & 0xf0) >> 4) > 9 || (b[0] & 0x0f) > 9 {
        humidity = -1;
    }

    let mut d = make("AmbientWeather-TX8300")
        .device(sensor_id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery", battery_low.to_string())
        .reading(IsmQuantity::TempC, temp_c);
    if humidity >= 0 {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }

    vec![d.extra("mic", "CHECKSUM").raw(&b)]
}

// ---------------------------------------------------------------------------
// auriol_4ld5661.c — Auriol 4-LD5661/4-LD5972/4-LD6313, Sempre 4-AH0423-4
// ---------------------------------------------------------------------------
pub fn auriol_4ld5661(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits != 52 {
            continue;
        }
        let b = row_bytes(row, 7);
        let id = b[0];
        let batt_ok = b[1] >> 7;

        if b[3] != 0xf0 || (b[1] & 0x40) != 0 {
            continue;
        }

        let temp_raw = ((u16::from(b[1] & 0x0f) << 12) | (u16::from(b[2]) << 4)) as i16;
        let temp_c = f64::from(temp_raw >> 4) * 0.1;
        let rain_raw = (u32::from(b[4]) << 12) | (u32::from(b[5]) << 4) | u32::from(b[6] >> 4);

        return vec![make("Auriol-4LD5661")
            .device(format!("{id:02x}"))
            .extra("battery_ok", batt_ok.to_string())
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::RainMm, f64::from(rain_raw))
            .extra("rain", rain_raw.to_string())
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// auriol_aft77b2.c — Auriol AFT 77 B2 temperature sensor
// ---------------------------------------------------------------------------
pub fn auriol_aft77b2(bb: &BitBuffer) -> Vec<Decoded> {
    // Upstream uses the first 68-bit row, not a repeated row.
    let Some(row) = bb.rows.iter().find(|r| r.bits == 68) else {
        return Vec::new();
    };

    let ptr = row_bytes(row, 9);
    if ptr[0] != 0xa5 {
        return Vec::new();
    }

    // Drop the prefix nibble and align the bytes.
    let mut frame = [0u8; 8];
    for (i, out) in frame.iter_mut().enumerate() {
        *out = (ptr[i] << 4) | (ptr[i + 1] >> 4);
    }

    if (add_bytes(&frame[..6]) as u8) != frame[6] {
        return Vec::new();
    }
    if lfsr_digest8(&frame[..6], 0x83, 0xec) != frame[7] {
        return Vec::new();
    }

    let id = frame[1];
    let mut temp_raw =
        i32::from(ptr[4] >> 4) * 100 + i32::from(ptr[4] & 0x0f) * 10 + i32::from(ptr[5] >> 4);
    if (ptr[3] & 0x08) != 0 {
        temp_raw = -temp_raw;
    }

    vec![make("Auriol-AFT77B2")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, f64::from(temp_raw) * 0.1)
        .extra("mic", "CRC")
        .raw(&ptr)]
}

// ---------------------------------------------------------------------------
// auriol_ahfl.c — Auriol AHFL 433B2 IPX4
// ---------------------------------------------------------------------------
pub fn auriol_ahfl(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 42) else {
        return Vec::new();
    };
    if row.bits != 42 {
        return Vec::new();
    }
    let b = row_bytes(row, 6);

    // Fixed message values.
    if (b[4] & 0xf0) != 0x40 || (b[3] & 0x01) != 0 {
        return Vec::new();
    }

    let nibble_sum = i32::from(b[0] & 0x0f)
        + i32::from(b[0] >> 4)
        + i32::from(b[1] & 0x0f)
        + i32::from(b[1] >> 4)
        + i32::from(b[2] & 0x0f)
        + i32::from(b[2] >> 4)
        + i32::from(b[3] & 0x0f)
        + i32::from(b[3] >> 4)
        + i32::from(b[4] >> 4);
    let checksum = (i32::from(b[4] & 0x0f) << 2) | i32::from((b[5] & 0xc0) >> 6);
    if (nibble_sum & 0x3f) != checksum {
        return Vec::new();
    }

    let id = b[0];
    let battery_ok = b[1] >> 7;
    let channel = (b[1] & 0x30) >> 4;
    let tx_button = (b[1] & 0x40) >> 6;
    let temp_raw = ((u16::from(b[1] & 0x0f) << 12) | (u16::from(b[2]) << 4)) as i16;
    let temp_c = f64::from(temp_raw >> 4) * 0.1;
    let humidity = b[3] >> 1;

    vec![make("Auriol-AHFL")
        .device(id.to_string())
        .extra("channel", (channel + 1).to_string())
        .extra("battery_ok", bool_int(battery_ok != 0))
        .extra("button", tx_button.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// auriol_hg02832.c — Auriol HG02832 / HG05124A-DCF / Rubicson 48957
// ---------------------------------------------------------------------------
pub fn auriol_hg02832(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 2 {
        return Vec::new();
    }
    if bb.rows[0].bits != 1 || bb.rows[1].bits != 40 {
        return Vec::new();
    }

    let mut row = bb.rows[1].clone();
    row.invert();
    let b = row_bytes(&row, 5);

    // CRC-8 poly 0x31 with the key reset for every byte.
    let d0 = b[0] ^ b[1] ^ b[2] ^ b[3];
    let chk = crc8(0x31, 0x53, &[d0]) ^ b[4];
    if chk != 0 {
        return Vec::new();
    }

    let id = b[0];
    let humidity = b[1];
    let batt_low = b[2] >> 7;
    let button = (b[2] & 0x40) >> 6;
    let channel = (b[2] & 0x30) >> 4;
    let temp_raw = ((u16::from(b[2] & 0x0f) << 12) | (u16::from(b[3]) << 4)) as i16;
    let temp_c = f64::from(temp_raw >> 4) * 0.1;

    vec![make("Auriol-HG02832")
        .device(id.to_string())
        .extra("channel", (channel + 1).to_string())
        .extra("battery_ok", bool_int(batt_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("button", button.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// auriol_hg04641a.c — Auriol HG04641A temperature station
// ---------------------------------------------------------------------------
pub fn auriol_hg04641a(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 36) else {
        return Vec::new();
    };
    if row.bits < 36 {
        return Vec::new();
    }

    let mut b = get_bytes(row, 0, 5);
    b[4] >>= 4; // only the top nibble of the 5th byte is real (36 bits)

    let sum = i32::from(b[0] >> 4)
        + i32::from(b[0] & 0x0f)
        + i32::from(b[1] >> 4)
        + i32::from(b[1] & 0x0f)
        + i32::from(b[2] >> 4)
        + i32::from(b[2] & 0x0f)
        + i32::from(b[3] >> 4)
        + i32::from(b[3] & 0x0f);
    if (sum & 0x0f) != i32::from(b[4]) {
        return Vec::new();
    }

    let flags = b[2] >> 4;
    if (flags & 0x6) != 0 || (flags & 0x01) == 0 {
        return Vec::new();
    }
    let battery_ok = (flags & 0x08) == 0;

    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let temp_raw = ((u16::from(b[2] & 0x0f) << 12) | (u16::from(b[3]) << 4)) as i16;
    let temp_decic = i32::from(temp_raw >> 4);
    if !(-400..=600).contains(&temp_decic) {
        return Vec::new();
    }

    vec![make("Auriol-HG04641A")
        .device(format!("{id:04x}"))
        .extra("battery_ok", bool_int(battery_ok))
        .reading(IsmQuantity::TempC, f64::from(temp_decic) * 0.1)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// baldr_rain.c — Baldr / RainPoint rain gauge
// ---------------------------------------------------------------------------
pub fn baldr_rain(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 36) else {
        return Vec::new();
    };
    // 36 bits expected, but a trailing 0 bit may be present.
    if row.bits > 37 {
        return Vec::new();
    }

    let b = row_bytes(row, 5);
    if (b[0] == 0 && b[2] == 0 && b[3] == 0) || (b[0] == 0xff && b[2] == 0xff && b[3] == 0xff) {
        return Vec::new();
    }

    let id = (u16::from(b[0]) << 4) | u16::from(b[1] >> 4);
    let flags = b[1] & 0x0f;
    let rain_in = (u32::from(b[2]) << 12) | (u32::from(b[3]) << 4) | u32::from(b[4] >> 4);
    let rain_inch = f64::from(rain_in) * 0.001;

    // The upstream field is inches; report it as millimetres as well so the
    // reading is in the unit the report type declares.
    vec![make("Baldr-Rain")
        .device(format!("{id:03x}"))
        .extra("flags", format!("{flags:x}"))
        .reading(IsmQuantity::RainMm, rain_inch * 25.4)
        .extra("rain_in", format!("{rain_inch:.3}"))
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// blueline.c — BlueLine Innovations Power Cost Monitor / B&D EM100B
// ---------------------------------------------------------------------------
pub fn blueline(bb: &BitBuffer) -> Vec<Decoded> {
    // Blueline uses inverted 0/1.
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }

    // The upstream decoder is stateful: the transmitter ID is normally supplied
    // as a decoder parameter, and the "auto" mode brute-forces it over several
    // frames. Without the runtime parameter the default context is ID 0 and no
    // auto search, which is what is reproduced here.
    const SENSOR_ID: u16 = 0;

    let mut out = Vec::new();
    for row in &rows {
        if row.bits != 32 {
            continue;
        }
        let b = row_bytes(row, 4);
        if b[0] != 0xfe {
            continue;
        }

        let message_type = b[1] & 0x03;
        let recv_crc = b[3];

        let offset_payload = ((u16::from(b[2]) << 8) | u16::from(b[1])).wrapping_sub(SENSOR_ID);
        let calc_crc = if message_type == 0 {
            // No offset required before CRC or data handling.
            crc8(0x07, 0x00, &b[1..3])
        } else {
            let offset_bytes = [(offset_payload & 0xff) as u8, (offset_payload >> 8) as u8];
            crc8(0x07, 0x00, &offset_bytes)
        };

        if calc_crc != recv_crc {
            continue;
        }

        let d = match message_type {
            0 => {
                let received_sensor_id = (u16::from(b[2]) << 8) | u16::from(b[1]);
                make("Blueline-PowerCost")
                    .device(received_sensor_id.to_string())
                    .extra("mic", "CRC")
                    .raw(&b)
            }
            1 => make("Blueline-PowerCost")
                .device(SENSOR_ID.to_string())
                .extra("gap", offset_payload.to_string())
                .extra("mic", "CRC")
                .raw(&b),
            2 => {
                let temperature = b[2];
                let flags = b[1] >> 2;
                let battery = (flags & 0x20) >> 5;
                let temperature_c = 0.436 * f64::from(temperature) - 30.36;
                make("Blueline-PowerCost")
                    .device(SENSOR_ID.to_string())
                    .extra("flags", format!("{flags:02x}"))
                    .extra("battery_ok", bool_int(battery == 0))
                    .reading(IsmQuantity::TempC, temperature_c)
                    .extra("mic", "CRC")
                    .raw(&b)
            }
            _ => make("Blueline-PowerCost")
                .device(SENSOR_ID.to_string())
                .extra("impulses", offset_payload.to_string())
                .extra("mic", "CRC")
                .raw(&b),
        };
        out.push(d);
    }

    out
}

// ---------------------------------------------------------------------------
// bm5.c — bm5-v2 12V automotive battery monitor
// ---------------------------------------------------------------------------
pub fn bm5(bb: &BitBuffer) -> Vec<Decoded> {
    // This device sends data inverted relative to the OOK_PWM output.
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let mut row = bb.rows[0].clone();
    row.invert();
    if row.bits != 88 {
        return Vec::new();
    }

    let b = row_bytes(&row, 11);

    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[10] == 0 {
        return Vec::new();
    }
    if b[6] == 0 && b[7] == 0 {
        return Vec::new();
    }
    if (add_bytes(&b[..10]) as u8) != b[10] {
        return Vec::new();
    }

    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let soh = b[3] >> 1;
    let charging_error = b[3] & 0x01;
    let soc = b[4] >> 1;
    let cranking_error = b[4] & 0x01;
    let mut temp = i32::from(b[5] >> 1);
    let temp_sign = b[5] & 0x01;
    let volt1 = (u16::from(b[7]) << 8) | u16::from(b[6]);
    let volt2 = (u16::from(b[9]) << 8) | u16::from(b[8]);
    if temp_sign == 1 {
        temp = -temp;
    }

    let battery_volt = f64::from(volt1) * 0.000625;
    let starting_volt = f64::from(volt2) * 0.000625;

    if soh > 100
        || soc > 100
        || !(0.0..=20.0).contains(&battery_volt)
        || !(0.0..=20.0).contains(&starting_volt)
    {
        return Vec::new();
    }

    vec![make("BM5-v2")
        .device(format!("{id:X}"))
        .extra("health_pct", soh.to_string())
        .extra("cranking_error", cranking_error.to_string())
        .extra("charge_pct", soc.to_string())
        .extra("charging_error", charging_error.to_string())
        .reading(IsmQuantity::TempC, f64::from(temp))
        .reading(IsmQuantity::BatteryVolts, battery_volt)
        .extra("starting_V", format!("{starting_volt:.2}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// brennenstuhl_rcs_2044.c — Brennenstuhl RCS 2044 remote (x1527)
// ---------------------------------------------------------------------------
pub fn brennenstuhl_rcs_2044(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();

    for row in &bb.rows {
        if row.bits != 25 {
            continue;
        }
        let b = row_bytes(row, 4);

        // Every second bit has to be 1.
        if (b[0] & 0xaa) != 0xaa || (b[1] & 0xaa) != 0xaa || (b[2] & 0xaa) != 0xaa || b[3] != 0x80 {
            continue;
        }

        // First 5 odd bits: system code; next 5: key row; next 2: key column.
        let system_code = (i32::from(b[0] & 0x40) >> 2)
            | (i32::from(b[0] & 0x10) >> 1)
            | i32::from(b[0] & 0x04)
            | (i32::from(b[0] & 0x01) << 1)
            | (i32::from(b[1] & 0x40) >> 6);

        let control_key = i32::from(b[1] & 0x10)
            | (i32::from(b[1] & 0x04) << 1)
            | (i32::from(b[1] & 0x01) << 2)
            | (i32::from(b[2] & 0x40) >> 5)
            | (i32::from(b[2] & 0x10) >> 4);

        let key = match control_key {
            0x10 => "A",
            0x08 => "B",
            0x04 => "C",
            0x02 => "D",
            0x01 => "E",
            _ => continue,
        };

        let on_off = ((b[2] & 0x04) >> 1) | (b[2] & 0x01);
        if on_off != 0x02 && on_off != 0x01 {
            continue;
        }

        out.push(
            make("Brennenstuhl-RCS2044")
                .device(system_code.to_string())
                .extra("key", key)
                .extra("state", if on_off == 0x02 { "ON" } else { "OFF" })
                .raw(&b),
        );
    }

    out
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // abmt.c: OOK_PULSE_PCM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 137.5,
                ..OokSpec::pcm(550.0, 2000.0, 5000.0)
            },
            abmt,
        ),
        // alecto.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 7000.0, 10000.0)
            },
            alectov1,
        ),
        // ambientweather_tx8300.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 6500.0, 8000.0)
            },
            ambientweather_tx8300,
        ),
        // auriol_4ld5661.c: OOK_PULSE_PPM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                sync_us: 2500.0,
                ..OokSpec::ppm(1000.0, 2000.0, 2500.0, 4000.0)
            },
            auriol_4ld5661,
        ),
        // auriol_aft77b2.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 230.0,
                ..OokSpec::ppm(500.0, 920.0, 1104.0, 2275.0)
            },
            auriol_aft77b2,
        ),
        // auriol_ahfl.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1037.5,
                ..OokSpec::ppm(2100.0, 4150.0, 4248.0, 9150.0)
            },
            auriol_ahfl,
        ),
        // auriol_hg02832.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 153.0,
                sync_us: 860.0,
                ..OokSpec::pwm(252.0, 612.0, 750.0, 62990.0)
            },
            auriol_hg02832,
        ),
        // auriol_hg04641a.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 494.0,
                ..OokSpec::ppm(980.0, 1976.0, 2500.0, 5000.0)
            },
            auriol_hg04641a,
        ),
        // baldr_rain.c: OOK_PULSE_PPM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(1000.0, 2000.0, 3000.0, 5000.0)
            },
            baldr_rain,
        ),
        // blueline.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(500.0, 1000.0, 2000.0, 8000.0)
            },
            blueline,
        ),
        // bm5.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 168.75,
                ..OokSpec::pwm(225.0, 675.0, 0.0, 6000.0)
            },
            bm5,
        ),
        // brennenstuhl_rcs_2044.c: OOK_PULSE_PWM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 242.0,
                ..OokSpec::pwm(320.0, 968.0, 1500.0, 4000.0)
            },
            brennenstuhl_rcs_2044,
        ),
    ]
}
