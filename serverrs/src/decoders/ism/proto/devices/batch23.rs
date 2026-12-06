//! Batch 23 of the native rtl_433 device port: PPM thermometers and weather
//! sensors.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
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

/// Solight TE44/TE66, EMOS E0107T (OOK_PULSE_PPM).
pub fn solight_te44(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 36) else {
        return Vec::new();
    };
    if row.bits != 37 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[3] & 0xF0 != 0xF0 {
        return Vec::new();
    }
    let mut tmp = [0u8; 5];
    tmp[..4].copy_from_slice(&b[..4]);
    tmp[3] &= 0xF0;
    tmp[4] = ((b[3] & 0x0F) << 4) | ((b[4] & 0xF0) >> 4);
    if crc8(0x31, 0x6C, &tmp) != 0 {
        return Vec::new();
    }
    let id = b[0];
    let channel = (b[1] & 0x30) >> 4;
    let raw = (((u16::from(b[1])) << 8) | u16::from(b[2])) as i16;
    let temp_c = f64::from(raw) * 0.1;
    vec![make("Solight-TE44")
        .device(id.to_string())
        .extra("channel", (channel + 1).to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "CRC")
        .raw(&b)]
}

/// TFA-Twin-Plus 30.3049 (OOK_PULSE_PPM, bit-reversed).
pub fn tfa_twin_plus_303049(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 36) else {
        return Vec::new();
    };
    if row.bits != 36 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b.iter().all(|v| *v == 0) {
        return Vec::new();
    }
    let rb: Vec<u8> = b.iter().map(|v| reverse8(*v)).collect();
    let sum_nibbles = u32::from(rb[0] >> 4)
        + u32::from(rb[0] & 0x0F)
        + u32::from(rb[1] >> 4)
        + u32::from(rb[1] & 0x0F)
        + u32::from(rb[2] >> 4)
        + u32::from(rb[2] & 0x0F)
        + u32::from(rb[3] >> 4)
        + u32::from(rb[3] & 0x0F);
    if u32::from(rb[4] & 0x0F) != (sum_nibbles & 0x0F) {
        return Vec::new();
    }
    let negative = b[2] & 7;
    let temp = (u16::from(rb[2] & 0x1F) << 4) | u16::from(rb[1] >> 4);
    let humidity = i32::from(rb[3] & 0x7F) - 28;
    let sensor_id = (rb[0] & 0x0F) | ((rb[0] & 0xC0) >> 2);
    let battery_low = b[1] >> 7;
    let channel = (b[0] >> 2) & 3;
    let temp_c = if negative != 0 {
        -((512.0 - f64::from(temp)) * 0.1)
    } else {
        f64::from(temp) * 0.1
    };
    vec![make("TFA-TwinPlus")
        .device(sensor_id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// ThermoPro TP08/TP12/TP20 (OOK_PULSE_PPM).
pub fn thermopro_tp12(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits != 41 {
            continue;
        }
        let b = row_bytes(row, 5);
        if b[..4].iter().all(|v| *v == 0) {
            continue;
        }
        if lfsr_digest8_reflect(&b[..4], 0x51, 0x04) != b[4] {
            continue;
        }
        let device = b[0];
        let temp1_raw = (u16::from(b[2] & 0xF0) << 4) | u16::from(b[1]);
        let temp2_raw = (u16::from(b[2] & 0x0F) << 8) | u16::from(b[3]);
        return vec![make("Thermopro-TP12")
            .device(device.to_string())
            .extra(
                "temperature_1_C",
                format!("{:.1}", (f64::from(temp1_raw) - 200.0) * 0.1),
            )
            .extra(
                "temperature_2_C",
                format!("{:.1}", (f64::from(temp2_raw) - 200.0) * 0.1),
            )
            .extra("mic", "CRC")
            .raw(&b)];
    }
    Vec::new()
}

/// ThermoPro-TX2 (OOK_PULSE_PPM).
pub fn thermopro_tx2(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 4, 36) else {
        return Vec::new();
    };
    if row.bits > 37 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[0] & 0xF0 != 0x90 && b[0] & 0xF0 != 0x50 {
        return Vec::new();
    }
    if (b[0] & 0x0F) == 0 && (b[1] >> 4) == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }
    let typ = b[0] >> 4;
    let id = ((u16::from(b[0] & 0x0F)) << 4) | u16::from(b[1] >> 4);
    let battery = b[1] & 0x08;
    let button = (b[1] & 0x04) >> 2;
    let channel = (b[1] & 0x03) + 1;
    let raw = (((u16::from(b[2])) << 8) | u16::from(b[3] & 0xF0)) as i16;
    let temp_c = f64::from(raw >> 4) * 0.1;
    let humidity = ((u16::from(b[3] & 0x0F)) << 4) | u16::from(b[4] >> 4);
    let mut d = make("Thermopro-TX2")
        .device(id.to_string())
        .extra("subtype", typ.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .extra("button", button.to_string());
    if humidity != 0xCC {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    vec![d.raw(&b)]
}

/// ThermoPro TX-2C/TX-2B (OOK_PULSE_PPM).
pub fn thermopro_tx2c(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 4, 36) else {
        return Vec::new();
    };
    if row.bits > 45 {
        return Vec::new();
    }
    let b = row_bytes(row, 6);
    if (b[..4].iter().all(|v| *v == 0)) || (b[..4].iter().all(|v| *v == 0xFF)) {
        return Vec::new();
    }
    if b[4] & 0x0F != 0 || b[5] != 0 {
        return Vec::new();
    }
    let id = ((u16::from(b[0] & 0x0F)) << 4) | u16::from(b[1] >> 4);
    let battery = (b[1] & 0x08) >> 3;
    let button = (b[1] & 0x04) >> 2;
    let channel = (b[1] & 0x03) + 1;
    let raw = (((u16::from(b[2])) << 8) | u16::from(b[3])) as i16;
    let temp_c = f64::from(raw >> 4) * 0.1;
    let humidity = ((u16::from(b[3] & 0x0F)) << 4) | u16::from(b[4] >> 4);
    let mut d = make("Thermopro-TX2C")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .extra("button", button.to_string());
    if humidity != 0x0A {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    vec![d.raw(&b)]
}

/// Thermor A6N 132TX (OOK_PULSE_PPM).
pub fn thermor_a6n_132tx(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 5 {
        return Vec::new();
    }
    let Some(row) = repeated_row(bb, 5, 32) else {
        return Vec::new();
    };
    if row.bits != 32 {
        return Vec::new();
    }
    let b = row_bytes(row, 4);
    let temp_raw = (u16::from(b[1]) << 8) | u16::from(b[2]);
    if temp_raw > 2500 {
        return Vec::new();
    }
    let lo_sum = u16::from(b[0] & 0x0F) + u16::from(b[1] & 0x0F) + u16::from(b[2] & 0x0F);
    let overflow = lo_sum >> 4;
    if (lo_sum & 0x0F) as u8 != b[3] & 0x0F {
        return Vec::new();
    }
    let id = (b[0] >> 4) & 0x0F;
    let hi_sum = u16::from(b[0] >> 4) + u16::from(b[1] >> 4) + u16::from(b[2] >> 4);
    let chk_hi = b[3] >> 4;
    let ok = if id == 4 {
        chk_hi == ((hi_sum + overflow) & 1) as u8
    } else {
        let chk_hi_msb = parity8(b[0] & 0x0F) ^ parity8(b[1] & 0x0F) ^ parity8(b[2]);
        let chk_hi_low = ((2 + (hi_sum & 1)) ^ overflow) as u8;
        chk_hi == ((chk_hi_msb << 3) | chk_hi_low)
    };
    if !ok {
        return Vec::new();
    }
    let channel = (b[0] >> 2) & 0x03;
    vec![make("Thermor-A6N132TX")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .reading(IsmQuantity::TempC, f64::from(temp_raw) * 0.1)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// Vauno EN8822C (OOK_PULSE_PPM).
pub fn vauno_en8822c(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits < 48 {
            continue;
        }
        let b = row_bytes(row, 6);
        let chk = ((u16::from(b[4] & 0x0F)) << 2) | u16::from(b[5] >> 6);
        let sum = add_nibbles(&b[..4]) + u16::from(b[4] >> 4) as u32;
        if sum == 0 || (sum & 0x3F) as u16 != chk {
            continue;
        }
        let id = b[0];
        let channel = ((b[1] & 0x30) >> 4) + 1;
        let battery_low = (b[4] & 0x10) >> 4;
        let raw = (((u16::from(b[1] & 0x0F)) << 12) | (u16::from(b[2]) << 4)) as i16;
        let temp_c = f64::from(raw >> 4) * 0.1;
        let humidity = b[3] >> 1;
        if !(-40.0..=70.0).contains(&temp_c) || humidity > 100 {
            continue;
        }
        return vec![make("Vauno-EN8822C")
            .device(id.to_string())
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }
    Vec::new()
}

/// Hyundai WS SENZOR remote temperature sensor (OOK_PULSE_PPM).
pub fn wssensor(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 4, 23) else {
        return Vec::new();
    };
    if row.bits != 24 {
        return Vec::new();
    }
    let b = row_bytes(row, 3);
    if b.iter().all(|v| *v == 0) || b.iter().all(|v| *v == 0xFF) {
        return Vec::new();
    }
    let raw = (((u16::from(b[0])) << 8) | u16::from(b[1] & 0xF0)) as i16;
    let battery = (b[1] & 0x08) >> 3;
    let startup = (b[1] & 0x04) >> 2;
    let channel = (b[1] & 0x03) + 1;
    let id = b[2];
    vec![make("Hyundai-WS")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery != 0))
        .reading(IsmQuantity::TempC, f64::from(raw >> 4) * 0.1)
        .extra("button", startup.to_string())
        .raw(&b)]
}

/// TS-FT002 tank level meter (OOK_PULSE_PPM).
pub fn ts_ft002(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut b = [0u8; 9];
    match row.bits {
        72 => b.copy_from_slice(&row_bytes(row, 9)),
        71 => {
            b[1..].copy_from_slice(&get_bytes(row, 7, 8));
            b[0] = row_bytes(row, 1)[0] >> 1;
        }
        70 => {
            b[1..].copy_from_slice(&get_bytes(row, 6, 8));
            b[0] = (row_bytes(row, 1)[0] >> 2) | 0x80;
        }
        _ => return Vec::new(),
    }
    if xor_bytes(&b) != 0 {
        return Vec::new();
    }
    reflect_bytes(&mut b[..8]);
    let id = b[1];
    let typ = b[2];
    if typ != 0x11 {
        return Vec::new();
    }
    let depth = (u16::from(b[3]) << 4) | u16::from(b[4] & 0x0F);
    let batt_low = b[4] >> 4;
    let mut transmit = b[5] >> 4;
    transmit = if transmit & 0x07 == 0x07 {
        5
    } else if transmit & 0x08 == 0x08 {
        30
    } else if transmit == 0 {
        180
    } else {
        0
    };
    let raw = (u16::from(b[6]) << 4) | u16::from(b[5] & 0x0F);
    vec![make("TS-FT002")
        .device(id.to_string())
        .extra("depth_cm", depth.to_string())
        .reading(IsmQuantity::TempC, (f64::from(raw) - 400.0) * 0.1)
        .extra("transmit_s", transmit.to_string())
        .extra("flags", batt_low.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// Eurochron temperature/humidity sensor (OOK_PULSE_PPM).
pub fn eurochron(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 36) else {
        return Vec::new();
    };
    if row.bits > 36 {
        return Vec::new();
    }
    let b = row_bytes(row, 6);
    if b[1] & 0x0F != 0 {
        return Vec::new();
    }
    let raw = (((u16::from(b[3])) << 8) | u16::from(b[4] & 0xF0)) as i16;
    let battery_low = b[1] >> 7;
    let button = (b[1] & 0x10) >> 4;
    vec![make("Eurochron-TH")
        .device(b[0].to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, f64::from(raw >> 4) * 0.1)
        .reading(IsmQuantity::HumidityPct, f64::from(b[2]))
        .extra("button", button.to_string())
        .raw(&b)]
}

/// Generic temperature sensor 1 (OOK_PULSE_PPM).
pub fn generic_temperature_sensor(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 10 {
        return Vec::new();
    }
    if bb.rows[1..10].iter().any(|r| r.bits != 24) {
        return Vec::new();
    }
    let b = row_bytes(&bb.rows[1], 3);
    if b.iter().all(|v| *v == 0) || b.iter().all(|v| *v == 0xFF) {
        return Vec::new();
    }
    let battery = (b[1] & 0xC0) >> 6;
    let raw = (((u16::from(b[1] & 0x3F)) << 10) | (u16::from(b[2]) << 2)) as i16;
    vec![make("Generic-Temperature")
        .device(b[0].to_string())
        .extra("battery_ok", battery.to_string())
        .reading(IsmQuantity::TempC, f64::from(raw >> 4) * 0.1)
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(972.0, 1932.0, 3000.0, 6000.0)
            },
            solight_te44,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(2000.0, 4000.0, 6000.0, 10000.0)
            },
            tfa_twin_plus_303049,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(500.0, 1500.0, 2000.0, 4000.0)
            },
            thermopro_tp12,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(2000.0, 4000.0, 7000.0, 10000.0)
            },
            thermopro_tx2,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(1958.0, 3825.0, 7000.0, 8643.0)
            },
            thermopro_tx2c,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(1000.0, 2000.0, 2000.0, 4000.0)
            },
            thermor_a6n_132tx,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(2000.0, 4000.0, 5000.0, 9500.0)
            },
            vauno_en8822c,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(1000.0, 2000.0, 2400.0, 4400.0)
            },
            wssensor,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 120.0,
                ..OokSpec::ppm(464.0, 948.0, 1200.0, 2000.0)
            },
            ts_ft002,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(1016.0, 2024.0, 2100.0, 8200.0)
            },
            eurochron,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(2000.0, 4000.0, 4800.0, 10000.0)
            },
            generic_temperature_sensor,
        ),
    ]
}
