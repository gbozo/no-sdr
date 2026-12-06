//! Batch 24 of the native rtl_433 device port: OOK remotes, weather sensors,
//! energy monitor and security sensors.
//!
//! `SKIPPED: nice_flor_s` (complex proprietary `pl_reverse`; can be added later).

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

/// Nexus sauna temperature sensor (OOK_PULSE_PPM).
pub fn nexus_sauna(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 36) else {
        return Vec::new();
    };
    if row.bits > 37 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[1] & 0x0F != 0x0F
        || b[0] == 0
        || b[4] & 0x10 != 0x10
        || (b[0] == 0xFF && b[2] == 0xFF && b[3] == 0xFF)
        || b[1] & 0x30 != 0x30
    {
        return Vec::new();
    }
    let id = b[0];
    let battery = b[1] & 0x80;
    let test = b[1] & 0x40;
    let raw = ((u16::from(b[2]) << 8) | u16::from(b[3])) as i16;
    vec![make("Nexus-Sauna")
        .device(id.to_string())
        .extra("channel", "4")
        .extra("battery_ok", bool_int(battery != 0))
        .reading(IsmQuantity::TempC, f64::from(raw) * 0.1)
        .extra("test", bool_int(test != 0))
        .raw(&b)]
}

/// Feron LED light remote (OOK_PULSE_PWM, inverted).
pub fn feron(bb: &BitBuffer) -> Vec<Decoded> {
    let mut inverted = bb.rows.clone();
    for row in &mut inverted {
        row.invert();
    }
    let mut chosen: Option<&BitRow> = None;
    for (i, row) in inverted.iter().enumerate() {
        if row.bits != 32 && row.bits != 33 {
            continue;
        }
        let b = row_bytes(row, 4);
        for other in inverted.iter().skip(i + 1) {
            if (other.bits == 32 || other.bits == 33)
                && row_bytes(other, 4)[..4] == b[..4]
            {
                chosen = Some(row);
                break;
            }
        }
        if chosen.is_some() {
            break;
        }
    }
    let Some(row) = chosen else {
        return Vec::new();
    };
    let b = row_bytes(row, 4);
    if b[2] ^ b[3] != 0xFF {
        return Vec::new();
    }
    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    vec![make("Feron-Remote")
        .device(format!("{id:04x}"))
        .extra("command", format!("{:02x}", b[2]))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// Generic wireless motion sensor (OOK_PULSE_PWM).
pub fn generic_motion(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits != 20 {
            continue;
        }
        let b = row_bytes(row, 3);
        if (b[1] == 0 && b[2] == 0)
            || (b[1] == 0xFF && b[2] == 0xF0)
            || repeated_row(bb, 3, 20).is_none()
        {
            continue;
        }
        let code = (u32::from(b[0]) << 12) | (u32::from(b[1]) << 4) | u32::from(b[2] >> 4);
        return vec![make("Generic-Motion")
            .extra("code", format!("{code:05x}"))
            .raw(&b)];
    }
    Vec::new()
}

/// RF-T0912 grill thermometer (OOK_PULSE_PWM, inverted).
pub fn grill_thermometer(bb: &BitBuffer) -> Vec<Decoded> {
    let mut temperature = 0i16;
    let mut repeats = 0usize;
    for source in &bb.rows {
        if source.bits != 24 {
            continue;
        }
        let mut row = source.clone();
        row.invert();
        let b = row_bytes(&row, 3);
        let checksum = b[0].wrapping_add(b[1]);
        if checksum != b[2] || checksum == 0 {
            continue;
        }
        let current = i16::from_be_bytes([b[0], b[1]]);
        if current != temperature {
            temperature = current;
            repeats = 0;
        } else {
            repeats += 1;
        }
    }
    if repeats < 1 {
        return Vec::new();
    }
    let overload = temperature == -1029;
    let mut d = make("RF-T0912")
        .extra("overload", bool_int(overload))
        .extra("mic", "CHECKSUM");
    if !overload {
        d = d.extra("temperature_F", temperature.to_string());
    }
    vec![d]
}

/// King Gates Stylo 4k gate remote (OOK_PULSE_PWM, inverted).
pub fn kinggates_stylo4k(bb: &BitBuffer) -> Vec<Decoded> {
    let mut inverted = bb.rows.clone();
    for row in &mut inverted {
        row.invert();
    }
    let ibb = BitBuffer { rows: inverted };
    let Some(row) = repeated_row(&ibb, 2, 89) else {
        return Vec::new();
    };
    if row.bits != 89 {
        return Vec::new();
    }
    let mut fix = 0u64;
    for i in 0..53 {
        fix |= u64::from(row.get_bit(i)) << i;
    }
    let mut hop = 0u32;
    for i in 0..32 {
        hop |= u32::from(row.get_bit(53 + i)) << i;
    }
    let mut hop_end = 0u8;
    for i in 85..89 {
        hop_end |= row.get_bit(i);
    }
    if (fix >> 16) & 1 == 0 || (fix >> 37) != 0 || hop_end != 0 {
        return Vec::new();
    }
    let serial = (((fix >> 21) & 0xFFFF) << 16) as u32 | (fix & 0xFFFF) as u32;
    let button = (fix >> 17) & 0x0F;
    let b = row_bytes(row, 12);
    vec![make("KingGates-Stylo4k")
        .device(format!("{serial:08X}"))
        .extra("button", format!("{button:x}"))
        .extra("encrypted", format!("{hop:08X}"))
        .raw(&b)]
}

/// Custom Omni Multisensor (OOK_PULSE_PWM).
pub fn omni(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 80) else {
        return Vec::new();
    };
    if row.bits > 82 {
        return Vec::new();
    }
    let b = row_bytes(row, 10);
    if crc8(0x97, 0xAA, &b[..9]) != b[9] {
        return Vec::new();
    }
    let format = b[0] >> 4;
    let id = b[0] & 0x0F;
    let payload = b[1..9].iter().map(|v| format!("{v:02x}")).collect::<String>();
    let mut d = make("Omni-Multisensor")
        .device(id.to_string())
        .extra("channel", format.to_string())
        .extra("mic", "CRC")
        .raw(&b);
    match format {
        0 => {
            let raw = ((u16::from(b[1]) << 8) | u16::from(b[2])) as i16;
            d = d
                .extra("temperature_C", format!("{:.2}", f64::from(raw >> 4) * 0.1))
                .extra("voltage_V", format!("{:.2}", f64::from(b[8]) * 0.01 + 3.0))
                .extra("payload", payload);
        }
        1 => {
            let raw = ((u16::from(b[1]) << 8) | u16::from(b[2])) as i16;
            let oraw = ((u16::from(b[2]) << 12) | (u16::from(b[3]) << 4)) as i16;
            d = d
                .extra("temperature_C", format!("{:.2}", f64::from(raw >> 4) * 0.1))
                .extra(
                    "temperature_2_C",
                    format!("{:.2}", f64::from(oraw >> 4) * 0.1),
                )
                .reading(IsmQuantity::HumidityPct, f64::from(b[4]))
                .extra("light_pct", b[5].to_string())
                .reading(
                    IsmQuantity::PressureHpa,
                    f64::from((u16::from(b[6]) << 8) | u16::from(b[7])) * 0.1,
                )
                .extra("voltage_V", format!("{:.2}", f64::from(b[8]) * 0.01 + 3.0));
        }
        _ => {
            d = d.extra("payload", payload);
        }
    }
    vec![d]
}

/// Philips AJ3650 outdoor temperature sensor (OOK_PULSE_PWM, inverted).
pub fn philips_aj3650(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(source) = bb.rows.first() else {
        return Vec::new();
    };
    if bb.rows.len() != 1 || source.bits != 112 {
        return Vec::new();
    }
    let mut row = source.clone();
    row.invert();
    let bb = row_bytes(&row, 14);
    if bb[0] >> 4 != 0 {
        return Vec::new();
    }
    let mut packet = [0u8; 4];
    for i in 0..4 {
        let a = bb[i + 1];
        let b = (bb[i + 5] << 4) | ((bb[i + 6] >> 4) & 0x0F);
        let c = bb[i + 10];
        packet[i] = (a & b) | (b & c) | (a & c);
    }
    if crc4(0x9, 1, &packet) != 0 {
        return Vec::new();
    }
    let channel_map = [2u8, 0, 1, 0, 3];
    let mut channel = packet[0] & 0x0F;
    channel = if channel as usize >= channel_map.len() {
        0
    } else {
        channel_map[channel as usize]
    };
    let raw = (u16::from(packet[1]) << 2) | u16::from(packet[2] >> 6);
    let battery_low = packet[3] & 0x40;
    vec![make("Philips-Temperature")
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, (f64::from(raw) - 500.0) * 0.1)
        .raw(&packet)]
}

/// Philips AJ7010 outdoor temperature sensor (OOK_PULSE_PWM, inverted).
pub fn philips_aj7010(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(source) = bb.rows.first() else {
        return Vec::new();
    };
    if bb.rows.len() != 1 || source.bits != 40 {
        return Vec::new();
    }
    let mut row = source.clone();
    row.invert();
    let b = row_bytes(&row, 5);
    if b[0] == 0 && b[2] == 0 && b[3] == 0 && b[4] == 0 {
        return Vec::new();
    }
    if b[0] != 0 {
        return Vec::new();
    }
    if xor_bytes(&b) != 0 && (xor_bytes(&b[..3]) ^ b[4]) != 0 {
        return Vec::new();
    }
    let channel = match b[1] {
        0x36 => 3,
        0x45 => 2,
        0x5A => 1,
        _ => 0,
    };
    let raw = (u16::from(b[3] & 0x3F) << 8) | u16::from(b[2]);
    let temp_c = (f64::from(raw) / 353.0) - 9.2;
    vec![make("Philips-AJ7010")
        .extra("channel", channel.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// Revolt NC-5642 energy meter (OOK_PULSE_PWM, inverted).
pub fn revolt_nc5462(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(source) = bb.rows.first() else {
        return Vec::new();
    };
    if bb.rows.len() != 1 || source.bits != 104 {
        return Vec::new();
    }
    let mut row = source.clone();
    row.invert();
    let b = row_bytes(&row, 13);
    let sum = add_bytes(&b[..11]);
    if sum == 0 || (sum & 0xFF) as u8 != b[11] {
        return Vec::new();
    }
    let button = b[0] >> 7;
    let id = (u16::from(b[0] & 0x7F) << 8) | u16::from(b[1]);
    let voltage = b[2];
    let current = (u16::from(b[3]) << 8) | u16::from(b[4]);
    let frequency = b[5];
    let power = (u16::from(b[6]) << 8) | u16::from(b[7]);
    let pf = b[8];
    let energy = (u16::from(b[9]) << 8) | u16::from(b[10]);
    vec![make("Revolt-NC5462")
        .device(id.to_string())
        .extra("voltage_V", voltage.to_string())
        .reading(IsmQuantity::CurrentA, f64::from(current) * 0.01)
        .extra("frequency_Hz", frequency.to_string())
        .reading(IsmQuantity::PowerW, f64::from(power) * 0.1)
        .extra("power_factor_VA", format!("{:.2}", f64::from(pf) * 0.01))
        .reading(IsmQuantity::EnergyKwh, f64::from(energy) * 0.01)
        .extra("button", button.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// TFA Drop rain gauge 30.3233.01 (OOK_PULSE_PWM, inverted).
pub fn tfa_drop_303233(bb: &BitBuffer) -> Vec<Decoded> {
    let mut inverted = bb.rows.clone();
    for row in &mut inverted {
        row.invert();
    }
    let ibb = BitBuffer { rows: inverted };
    let Some(row) = repeated_row(&ibb, 2, 66) else {
        return Vec::new();
    };
    if row.bits > 82 {
        return Vec::new();
    }
    let b = row_bytes(row, 8);
    if b[0] & 0xF0 != 0x30 {
        return Vec::new();
    }
    if lfsr_digest8_reflect(&b[..7], 0x31, 0xF4) != b[7] {
        return Vec::new();
    }
    let id = (u32::from(b[0] & 0x0F) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let rain_counter = (u16::from(b[6]) << 8).wrapping_add(u16::from(b[4])).wrapping_add(10);
    let battery_low = b[3] >> 7;
    vec![make("TFA-Drop")
        .device(format!("{id:5x}"))
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::RainMm, f64::from(rain_counter) * 0.254)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

const WIND_DIR: [u16; 16] = [
    157, 45, 135, 67, 180, 22, 112, 90, 225, 337, 247, 315, 202, 0, 270, 292,
];

/// Thermor DG950 weather station (OOK_PULSE_PWM, 13 rows).
pub fn thermor(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 13 {
        return Vec::new();
    }
    let mut b = [0u8; 13];
    for (i, row) in bb.rows.iter().enumerate() {
        if row.bits != 9 || row.get_bit(0) != 0 {
            return Vec::new();
        }
        b[i] = get_byte(row, 1);
    }
    reflect_bytes(&mut b);
    if b[0] == 0xFF
        && b[1] == b[2]
        && b[1] == b[4]
        && b[1] == b[5]
        && b[1] == b[6]
        && b[1] == b[7]
        && b[1] == b[8]
        && b[1] == b[10]
    {
        let id = !b[1];
        return vec![make("Thermor-DG950")
            .device(id.to_string())
            .extra("pairing", "1")
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }
    let id = !b[0];
    if (b[1].wrapping_add(b[10]) & 0xFF).wrapping_add(1) != b[3] {
        return Vec::new();
    }
    let temp_int = f64::from(b[1]) - 195.0;
    let temp_dec = (f64::from(b[10]) - 245.0) * 0.1;
    let temp_c = temp_int + temp_dec;
    let rain_rate1 = !b[2];
    let rain_rate2 = (!b[12]).wrapping_sub(7);
    if rain_rate1 != rain_rate2 {
        return Vec::new();
    }
    let mut d = make("Thermor-DG950")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("rain_rate_mm_h", format!("{:.1}", f64::from(rain_rate1) * 0.1));
    if b[4] != 0xFF && b[5] != 0xFF {
        if b[4] != b[5] {
            return Vec::new();
        }
        d = d.extra("wind_dir_deg", WIND_DIR[(b[4] & 0x0F) as usize].to_string());
    }
    let wind_chk = (!b[6]).wrapping_add(!b[7]).wrapping_add(!b[8]);
    if wind_chk != !b[9] {
        return Vec::new();
    }
    if b[8] != 0xFF {
        let wind_raw = u16::from(!b[6]) | (u16::from(!b[7]) << 8);
        let wind_coef = !b[8];
        let ratio = if wind_raw < 256 {
            f64::from(wind_raw) * -0.000_174_6 + 0.155
        } else {
            0.11
        };
        let speed = (ratio * (f64::from(wind_raw) - f64::from(wind_coef) + 45.0)).max(0.0);
        d = d.extra("wind_avg_km_h", format!("{speed:.1}"));
    }
    d = d.extra("pairing", "0").extra("mic", "CHECKSUM").raw(&b);
    vec![d]
}

/// WEC-2103 temperature/humidity sensor (OOK_PULSE_PPM).
pub fn wec2103(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 6 || bb.rows[2].bits != 42 {
        return Vec::new();
    }
    let mut b = get_bytes(&bb.rows[3], 0, 5);
    let crc_received = b[1] >> 4;
    b[1] = (b[1] & 0x0F) | ((b[4] & 0x0F) << 4);
    let crc_calc = crc4(0x3, 0, &b[..4]) ^ (b[4] >> 4);
    if crc_calc != crc_received {
        return Vec::new();
    }
    let raw = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);
    let flags = b[1] & 0x0F;
    let temp_f = (f64::from(raw) - 900.0) * 0.1;
    let humidity = (b[3] & 0x0F) * 10 + (b[4] >> 4);
    let button = (b[1] & 0x08) >> 3;
    let battery_low = (b[1] & 0x04) >> 2;
    vec![make("WEC-2103")
        .device(b[0].to_string())
        .extra("channel", (b[4] & 0x0F).to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .extra("button", button.to_string())
        .extra("temperature_F", format!("{temp_f:.2}"))
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("flags", flags.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(1000.0, 2000.0, 3000.0, 5000.0)
            },
            nexus_sauna,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 150.0,
                ..OokSpec::pwm(350.0, 750.0, 2000.0, 10000.0)
            },
            feron,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 2454.0,
                tolerance_us: 390.0,
                ..OokSpec::pwm(888.0, 1558.0, 1200.0, 4086.0)
            },
            generic_motion,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 980.0,
                tolerance_us: 180.0,
                ..OokSpec::pwm(252.0, 736.0, 5000.0, 8068.0)
            },
            grill_thermometer,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                ..OokSpec::pwm(400.0, 1100.0, 2000.0, 12000.0)
            },
            kinggates_stylo4k,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 600.0,
                tolerance_us: 100.0,
                ..OokSpec::pwm(200.0, 400.0, 500.0, 1250.0)
            },
            omni,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::pwm(2000.0, 6000.0, 0.0, 30000.0)
            },
            philips_aj3650,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 1000.0,
                tolerance_us: 1000.0,
                ..OokSpec::pwm(2000.0, 6000.0, 0.0, 30000.0)
            },
            philips_aj7010,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 10024.0,
                tolerance_us: 60.0,
                ..OokSpec::pwm(200.0, 320.0, 0.0, 272.0)
            },
            revolt_nc5462,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 750.0,
                tolerance_us: 80.0,
                ..OokSpec::pwm(255.0, 510.0, 1300.0, 2500.0)
            },
            tfa_drop_303233,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 1438.0,
                tolerance_us: 400.0,
                ..OokSpec::pwm(680.0, 2100.0, 3000.0, 8000.0)
            },
            thermor,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 475.0,
                ..OokSpec::ppm(1900.0, 3800.0, 4400.0, 9400.0)
            },
            wec2103,
        ),
    ]
}
