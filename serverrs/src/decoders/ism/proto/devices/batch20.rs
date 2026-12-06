//! Batch 20 of the native rtl_433 device port.
//!
//! The Fine Offset weather family (`fineoffset_wh5rb` … `fineoffset_ws90`) and
//! the two LaCrosse TX series transmitters. Each function follows the
//! corresponding `src/devices/*.c` callback; the section comments name the
//! upstream file. The disabled upstream device (`fineoffset_wh5rb`) is ported
//! too, since the registry does not model the `disabled` flag.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// The C decoders report boolean fields as `DATA_INT` 0/1.
fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

/// `bitbuffer_search` starting at an arbitrary bit offset.
fn find_pattern_from(
    row: &BitRow,
    pattern: &[u8],
    pattern_bits: usize,
    from: usize,
) -> Option<usize> {
    if pattern_bits == 0 || from >= row.bits || row.bits < pattern_bits {
        return None;
    }
    (from..=row.bits - pattern_bits).find(|&at| row.pattern_at(pattern, pattern_bits, at))
}

/// `decode_3bcd` from lacrosse_tx22uit.c: three nibbles packed as
/// `[low nibble of p, high nibble of p+1, low nibble of p+1]`.
fn decode_3bcd(b: &[u8], p: usize) -> i32 {
    i32::from(b[p] & 0x0f) * 100 + i32::from(b[p + 1] >> 4) * 10 + i32::from(b[p + 1] & 0x0f)
}

/// `decode_3nybble` from lacrosse_tx22uit.c: a 12-bit big-endian value.
fn decode_3nybble(b: &[u8], p: usize) -> i32 {
    (i32::from(b[p] & 0x0f) << 8) | i32::from(b[p + 1])
}

// ---------------------------------------------------------------------------
// fineoffset.c — Agimex Rosenborg 66796 (collides with WH5)
// ---------------------------------------------------------------------------
pub fn fineoffset_wh5rb(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    if row.bits != 47 || get_byte(row, 0) != 0xfe {
        return Vec::new();
    }

    let b = get_bytes(row, 7, 5);

    if b[4] != crc8(0x31, 0x00, &b[..4]) {
        return Vec::new();
    }

    let kind = b[0] >> 4;
    if kind != 4 {
        return Vec::new();
    }

    let id = (u32::from(b[0] & 0x0f) << 4) | (u32::from(b[1]) >> 4);

    let mut temp_raw = i32::from((u16::from(b[1]) & 0x0f) << 8 | u16::from(b[2]));
    if temp_raw & 0x800 != 0 {
        temp_raw &= 0x7ff;
        temp_raw = -temp_raw;
    }
    let temperature = f64::from(temp_raw) * 0.1;

    let humidity = b[3];

    let mut d = make("Rosenborg-66796")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temperature)
        .extra("mic", "CRC")
        .raw(&b);
    if humidity != 0xff {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    vec![d]
}

// ---------------------------------------------------------------------------
// fineoffset_wh1050.c — Fine Offset WH1050 (OOK) and TFA 30.3151 (FSK)
// ---------------------------------------------------------------------------
/// The shared 72-bit message decoder, `bitpos` pointing at the first byte.
/// `fsk` selects the TFA 30.3151 scaling (`TYPE_FSK` upstream).
fn wh1050_message(row: &BitRow, bitpos: usize, fsk: bool) -> Option<Decoded> {
    let b = get_bytes(row, bitpos, 9);

    if crc8(0x31, 0x00, &b) != 0 {
        return None;
    }

    let msg_type = b[0] >> 4;
    let device_id = (u16::from(b[0] & 0x0f) << 4) | u16::from(b[1] >> 4);
    let battery_low = b[1] & 0x04;
    let model = if fsk {
        "TFA-303151"
    } else {
        "Fineoffset-WH1050"
    };

    if msg_type == 5 {
        let temp_sign = (b[1] & 0x08) >> 3;
        let temp_raw = (u16::from(b[1]) & 0x03) << 8 | u16::from(b[2]);
        let rain_raw = (u16::from(b[6]) << 8) | u16::from(b[7]);
        let (temperature, rain) = if fsk {
            let mut t = f64::from(temp_raw) * 0.1;
            if temp_sign != 0 {
                t = -t;
            }
            (t, f64::from(rain_raw) * 0.5)
        } else {
            (
                (f64::from(temp_raw) - 400.0) * 0.1,
                f64::from(rain_raw) * 0.3,
            )
        };
        let humidity = b[3];
        let speed = f64::from(b[4]) * 0.34 * 3.6;
        let gust = f64::from(b[5]) * 0.34 * 3.6;

        Some(
            make(model)
                .device(format!("{device_id:02X}"))
                .extra("msg_type", msg_type.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temperature)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::WindAvgMs, speed / 3.6)
                .extra("wind_avg_km_h", format!("{speed:.2}"))
                .reading(IsmQuantity::WindGustMs, gust / 3.6)
                .extra("wind_max_km_h", format!("{gust:.2}"))
                .reading(IsmQuantity::RainMm, rain)
                .extra("mic", "CRC")
                .raw(&b),
        )
    } else if msg_type == 6 {
        let hours = i32::from((b[2] & 0x30) >> 4) * 10 + i32::from(b[2] & 0x0f);
        let minutes = i32::from(b[3] >> 4) * 10 + i32::from(b[3] & 0x0f);
        let seconds = i32::from(b[4] >> 4) * 10 + i32::from(b[4] & 0x0f);
        let year = i32::from(b[5] >> 4) * 10 + i32::from(b[5] & 0x0f) + 2000;
        let month = i32::from((b[6] & 0x10) >> 4) * 10 + i32::from(b[6] & 0x0f);
        let day = i32::from(b[7] >> 4) * 10 + i32::from(b[7] & 0x0f);
        let clock = format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}");

        Some(
            make(model)
                .device(format!("{device_id:02X}"))
                .extra("msg_type", msg_type.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .extra("radio_clock", clock)
                .extra("mic", "CRC")
                .raw(&b),
        )
    } else {
        None
    }
}

pub fn fineoffset_wh1050(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let bits = row.bits;
    let first = get_byte(row, 0);

    let bitpos = if bits == 79 && first == 0xfe {
        7
    } else if bits == 80 && first == 0xff {
        8
    } else {
        return Vec::new();
    };

    wh1050_message(row, bitpos, false).into_iter().collect()
}

pub fn tfa_303151(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let bits = row.bits;
    if bits <= 112 || bits >= 1000 {
        return Vec::new();
    }

    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];
    let mut out = Vec::new();
    let mut bitpos = 0usize;
    loop {
        let Some(found) = find_pattern_from(row, &PREAMBLE, 24, bitpos) else {
            break;
        };
        // Upstream only checks that 72 bits follow the *start* of the sync
        // word, not that the whole 9-byte payload is present.
        if found + 72 > bits {
            break;
        }
        if let Some(d) = wh1050_message(row, found + 24, true) {
            out.push(d);
        }
        bitpos = found + 123;
    }
    out
}

// ---------------------------------------------------------------------------
// fineoffset_wh1080.c — Fine Offset WH1080/WH3080 (OOK and FSK)
// ---------------------------------------------------------------------------
const WIND_DIR_DEGR: [i32; 16] = [
    0, 23, 45, 68, 90, 113, 135, 158, 180, 203, 225, 248, 270, 293, 315, 338,
];

fn wh1080_row(row: &BitRow, fsk: bool) -> Option<Decoded> {
    let bits = row.bits;
    let mut b = [0u8; 11];
    // EPB = 8 preamble bits, SPB = 7 preamble bits (affects the lux->W/m2 fit).
    let short_preamble: bool;
    let sens_msg: usize;

    if fsk {
        const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];
        let start = row.find_pattern(&PREAMBLE, 24)?;
        let bit_offset = start + 24;
        if bit_offset + 11 * 8 > bits {
            return None;
        }
        // The last preamble byte is included and replaced with the OOK payload
        // marker; the payload starts at bit_offset.
        let v = get_bytes(row, bit_offset - 8, 11);
        b.copy_from_slice(&v);
        b[0] = 0xff;
        short_preamble = false;
        sens_msg = 10;
    } else if (88..100).contains(&bits) {
        let v = get_bytes(row, 0, 11);
        b.copy_from_slice(&v);
        short_preamble = false;
        sens_msg = 10;
    } else if bits == 87 {
        // 7 preamble bits: shift the buffer by one bit and rebuild byte 0.
        let v = get_bytes(row, 7, 10);
        b[1..11].copy_from_slice(&v);
        b[0] = (get_byte(row, 0) >> 1) | 0x80;
        short_preamble = true;
        sens_msg = 10;
    } else if bits == 64 {
        let v = get_bytes(row, 0, 8);
        b[..8].copy_from_slice(&v);
        short_preamble = false;
        sens_msg = 7;
    } else if bits == 63 {
        let v = get_bytes(row, 7, 7);
        b[1..8].copy_from_slice(&v);
        b[0] = (get_byte(row, 0) >> 1) | 0x80;
        short_preamble = true;
        sens_msg = 7;
    } else {
        return None;
    }

    if b[0] != 0xff {
        return None; // preamble missing
    }

    if sens_msg == 10 {
        if crc8(0x31, 0xff, &b[..11]) != 0 {
            return None;
        }
    } else if crc8(0x31, 0xff, &b[..8]) != 0 {
        return None;
    }

    let msg_type = match b[1] >> 4 {
        0x0a => 0, // WH1080/3080 weather
        0x0b => 1, // WH1080/3080 datetime
        0x07 => 2, // WH3080 UV/light
        _ => return None,
    };

    let temperature = if !fsk {
        let temp_raw = i32::from((u16::from(b[2]) & 0x03) << 8 | u16::from(b[3]));
        (f64::from(temp_raw) - 400.0) * 0.1
    } else {
        let mut temp_raw = i32::from((u16::from(b[2]) & 0x0f) << 8 | u16::from(b[3]));
        if temp_raw & 0x800 != 0 {
            temp_raw &= 0x7ff;
            temp_raw = -temp_raw;
        }
        f64::from(temp_raw) * 0.1
    };

    let humidity = b[4];
    let direction_deg = WIND_DIR_DEGR[usize::from(b[9] & 0x0f)];
    let speed = f64::from(b[5]) * 0.34 * 3.6;
    let gust = f64::from(b[6]) * 0.34 * 3.6;
    let rain_raw = i32::from((u16::from(b[7]) & 0x0f) << 8 | u16::from(b[8]));
    let rain = f64::from(rain_raw) * 0.3;
    let device_id = (u16::from(b[1] & 0x0f) << 4) | u16::from(b[2] >> 4);
    let battery_low = (b[9] >> 4) == 1;

    // UV data.
    let uv_sensor_id = device_id;
    let uv_status_ok = b[3] == 85;
    let uv_index = b[2] & 0x0f;

    // Light data.
    let light = i32::from(b[4]) << 16 | i32::from(b[5]) << 8 | i32::from(b[6]);
    let lux = f64::from(light) * 0.1;
    let wm = if short_preamble {
        f64::from(light) / 1265.8
    } else {
        f64::from(light) / 6830.0
    };

    // Time data.
    let signal_type = (b[2] & 0x0f) == 10;
    let signal_type_str = if signal_type { "DCF77" } else { "WWVB/MSF" };
    let hours = i32::from((b[3] & 0x30) >> 4) * 10 + i32::from(b[3] & 0x0f);
    let minutes = i32::from(b[4] >> 4) * 10 + i32::from(b[4] & 0x0f);
    let seconds = i32::from(b[5] >> 4) * 10 + i32::from(b[5] & 0x0f);
    let year = i32::from(b[6] >> 4) * 10 + i32::from(b[6] & 0x0f) + 2000;
    let month = i32::from((b[7] & 0x10) >> 4) * 10 + i32::from(b[7] & 0x0f);
    let day = i32::from(b[8] >> 4) * 10 + i32::from(b[8] & 0x0f);

    match msg_type {
        0 => Some(
            make("Fineoffset-WHx080")
                .device(device_id.to_string())
                .extra("subtype", msg_type.to_string())
                .extra("battery_ok", bool_int(!battery_low))
                .reading(IsmQuantity::TempC, temperature)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::WindDirDeg, f64::from(direction_deg))
                .reading(IsmQuantity::WindAvgMs, speed / 3.6)
                .extra("wind_avg_km_h", format!("{speed:.2}"))
                .reading(IsmQuantity::WindGustMs, gust / 3.6)
                .extra("wind_max_km_h", format!("{gust:.2}"))
                .reading(IsmQuantity::RainMm, rain)
                .extra("mic", "CRC")
                .raw(&b),
        ),
        1 => {
            let clock =
                format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}");
            Some(
                make("Fineoffset-WHx080")
                    .device(device_id.to_string())
                    .extra("subtype", msg_type.to_string())
                    .extra("signal", signal_type_str)
                    .extra("radio_clock", clock)
                    .extra("mic", "CRC")
                    .raw(&b),
            )
        }
        _ => Some(
            make("Fineoffset-WHx080")
                .device(uv_sensor_id.to_string())
                .extra("subtype", msg_type.to_string())
                .extra("uv_status", if uv_status_ok { "OK" } else { "ERROR" })
                .reading(IsmQuantity::UvIndex, f64::from(uv_index))
                .reading(IsmQuantity::LuxLx, lux)
                .extra("wm", format!("{wm:.2}"))
                .extra("mic", "CRC")
                .raw(&b),
        ),
    }
}

pub fn fineoffset_wh1080(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    wh1080_row(&bb.rows[0], false).into_iter().collect()
}

pub fn fineoffset_wh1080_fsk(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    wh1080_row(&bb.rows[0], true).into_iter().collect()
}

// ---------------------------------------------------------------------------
// fineoffset_wh31l.c — Ambient Weather WH31L (FineOffset WH57)
// ---------------------------------------------------------------------------
pub fn fineoffset_wh31l(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some(start) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };

    let b = get_bytes(row, start + 24, 9);

    if b[0] != 0x57 {
        return Vec::new();
    }

    if crc8(0x31, 0x00, &b[..8]) != 0 {
        return Vec::new();
    }
    if (add_bytes(&b[..8]).wrapping_sub(u32::from(b[8])) & 0xff) != 0 {
        return Vec::new();
    }

    let state = b[1] >> 4;
    let id = (u32::from(b[1] & 0x0f) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let flags = (u32::from(state) << 12) | (u32::from(b[4]) << 4) | u32::from(b[5] >> 4);
    let battery_ok = (b[4] & 0x06) >> 1;
    let s_dist = b[5] & 0x3f;
    let s_count = b[6];

    let state_str = match state {
        0 => "reset",
        1 => "interference",
        4 => "noise",
        8 => "strike",
        _ => "unknown",
    };

    let mut d = make("FineOffset-WH31L")
        .device(id.to_string())
        .extra("battery_ok", format!("{:.1}", f64::from(battery_ok) * 0.5))
        .extra("state", state_str)
        .extra("flags", format!("{flags:04x}"))
        .reading(IsmQuantity::StrikeCount, f64::from(s_count))
        .extra("mic", "CRC")
        .raw(&b);
    if s_dist != 63 {
        d = d.reading(IsmQuantity::LightningKm, f64::from(s_dist));
    }
    vec![d]
}

// ---------------------------------------------------------------------------
// fineoffset_wh43.c — Fine Offset WH43 air quality sensor
// ---------------------------------------------------------------------------
pub fn fineoffset_wh43(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some(pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let bit_offset = pos + 24;
    if bit_offset + 10 * 8 > row.bits {
        return Vec::new();
    }
    let b = get_bytes(row, bit_offset, 10);

    if b[0] != 0x43 {
        return Vec::new();
    }

    let crc = crc8(0x31, 0x00, &b[..8]);
    let sum = add_bytes(&b[..9]) & 0xff;
    if crc != b[8] || sum != u32::from(b[9]) {
        return Vec::new();
    }

    let id = (u32::from(b[1]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let pm25 = (u32::from(b[4] & 0x3f) << 8) | u32::from(b[5]);
    let pm100 = (u32::from(b[6] & 0x3f) << 8) | u32::from(b[7]);
    let batt_bars = ((b[4] & 0x40) >> 4) | ((b[6] & 0xc0) >> 6);
    let ext_power = batt_bars == 6;
    let batt_lvl = (f64::from(batt_bars) * 0.2).min(1.0);
    let battery_pct = (100.0 * batt_lvl) as i64;

    vec![make("Fineoffset-WH43")
        .device(format!("{id:06x}"))
        .extra("battery_ok", bool_int(batt_bars > 1))
        .reading(IsmQuantity::BatteryPct, 100.0 * batt_lvl)
        .extra("battery_pct", battery_pct.to_string())
        .extra("ext_power", bool_int(ext_power))
        .extra("pm2_5_ug_m3", (pm25 / 10).to_string())
        .extra("estimated_pm10_0_ug_m3", (pm100 / 10).to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fineoffset_wh45.c — Fine Offset WH45 air quality sensor
// ---------------------------------------------------------------------------
pub fn fineoffset_wh45(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    if bits < 170 || bits > 240 {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let bit_offset = pos + 24;
    if bit_offset + 15 * 8 > bits {
        return Vec::new();
    }
    let b = get_bytes(row, bit_offset, 15);

    if b[0] != 0x45 {
        return Vec::new();
    }

    let crc = crc8(0x31, 0x00, &b[..13]);
    let chk = (add_bytes(&b[..14]) & 0xff) as u8;
    if crc != b[13] || chk != b[14] {
        return Vec::new();
    }

    let id = (u32::from(b[1]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let temp_raw = (u16::from(b[4]) & 0x7) << 8 | u16::from(b[5]);
    let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;
    let humidity = b[6];
    let battery_bars = ((b[7] & 0x40) >> 4) | ((b[9] & 0xc0) >> 6);
    let ext_power = battery_bars == 6;
    let battery_ok = (f64::from(battery_bars) * 0.2).min(1.0);
    let pm2_5_raw = (u16::from(b[7]) & 0x3f) << 8 | u16::from(b[8]);
    let pm2_5 = f64::from(pm2_5_raw) * 0.1;
    let pm10_raw = (u16::from(b[9]) & 0x3f) << 8 | u16::from(b[10]);
    let pm10 = f64::from(pm10_raw) * 0.1;
    let co2 = (u16::from(b[11]) << 8) | u16::from(b[12]);

    vec![make("Fineoffset-WH45")
        .device(format!("{id:06x}"))
        .extra("battery_ok", format!("{battery_ok:.1}"))
        .reading(IsmQuantity::BatteryPct, 100.0 * battery_ok)
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("pm2_5_ug_m3", format!("{pm2_5:.1}"))
        .extra("pm10_ug_m3", format!("{pm10:.1}"))
        .extra("co2_ppm", co2.to_string())
        .extra("ext_power", bool_int(ext_power))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fineoffset_wh46.c — Fine Offset WH46 air quality sensor
// ---------------------------------------------------------------------------
pub fn fineoffset_wh46(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some(pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let bit_offset = pos + 24;
    if bit_offset + 21 * 8 > row.bits {
        return Vec::new();
    }
    let b = get_bytes(row, bit_offset, 21);

    if b[0] != 0x46 {
        return Vec::new();
    }

    let crc = crc8(0x31, 0x00, &b[..19]);
    let sum = (add_bytes(&b[..20]) & 0xff) as u8;
    if crc != b[19] || sum != b[20] {
        return Vec::new();
    }

    let id = (u32::from(b[1]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let temp_raw = (u16::from(b[4]) & 0x7) << 8 | u16::from(b[5]);
    let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;
    let humidity = b[6];
    let battery_bars = ((b[7] & 0x40) >> 4) | ((b[9] & 0xc0) >> 6);
    let ext_power = battery_bars == 6;
    let batt_lvl = (f64::from(battery_bars) * 0.2).min(1.0);
    let pm2_5_raw = (u16::from(b[7]) & 0x3f) << 8 | u16::from(b[8]);
    let pm2_5 = f64::from(pm2_5_raw) * 0.1;
    let pm10_raw = (u16::from(b[9]) & 0x3f) << 8 | u16::from(b[10]);
    let pm10 = f64::from(pm10_raw) * 0.1;
    let co2 = (u16::from(b[11]) << 8) | u16::from(b[12]);
    let pm1_raw = (u16::from(b[13]) << 8) | u16::from(b[14]);
    let pm1 = f64::from(pm1_raw) * 0.1;
    let pm4_raw = (u16::from(b[15]) << 8) | u16::from(b[16]);
    let pm4 = f64::from(pm4_raw) * 0.1;
    let unknown = (u16::from(b[17]) << 8) | u16::from(b[18]);

    vec![make("Fineoffset-WH46")
        .device(format!("{id:06x}"))
        .extra("battery_ok", bool_int(battery_bars > 1))
        .reading(IsmQuantity::BatteryPct, 100.0 * batt_lvl)
        .extra("battery_pct", format!("{:.1}", 100.0 * batt_lvl))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("pm1_ug_m3", format!("{pm1:.1}"))
        .extra("pm2_5_ug_m3", format!("{pm2_5:.1}"))
        .extra("pm4_ug_m3", format!("{pm4:.1}"))
        .extra("pm10_ug_m3", format!("{pm10:.1}"))
        .extra("co2_ppm", co2.to_string())
        .extra("unknown", unknown.to_string())
        .extra("ext_power", bool_int(ext_power))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fineoffset_wh52.c — Fine Offset / Ecowitt WH52 soil moisture sensor
// ---------------------------------------------------------------------------
pub fn fineoffset_wh52(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    if bits < 200 {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let bit_offset = pos + 24;
    if bit_offset + 24 * 8 > bits {
        return Vec::new();
    }
    let b = get_bytes(row, bit_offset, 24);

    if b[0] != 0xa2 {
        return Vec::new();
    }

    if (add_bytes(&b[..23]) & 0xff) != u32::from(b[23]) {
        return Vec::new();
    }
    if crc8(0x31, 0x00, &b[..22]) != b[22] {
        return Vec::new();
    }

    let id = format!("{:02x}{:02x}{:02x}", b[1], b[2], b[3]);
    let boost = (b[4] & 0xe0) >> 5;
    let temp_raw = (u16::from(b[4]) & 0x1f) << 8 | u16::from(b[5]);
    let temp_c = f64::from(temp_raw) * 0.1 - 40.0;
    let moisture = b[6];
    let moist_raw = i32::from(b[8] & 0xf0) << 4 | i32::from(b[7]);
    let ec_raw = (i32::from(b[8] & 0x0f) << 16) | (i32::from(b[9]) << 8) | i32::from(b[10]);
    let ec_uscm = f64::from(ec_raw) / 25.6;
    let ec_range = b[11] >> 4;
    let battery_mv = i32::from(b[20]) * 20;

    let mut batt_lvl = f64::from(battery_mv - 1300) * (1.0 / 300.0);
    if batt_lvl < 0.0 {
        batt_lvl = 0.0;
    }
    if batt_lvl > 1.0 {
        batt_lvl = 1.0;
    }

    vec![make("Fineoffset-WH52")
        .device(id)
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
        .extra("moisture_raw", moist_raw.to_string())
        .extra("conductivity_uS_cm", format!("{ec_uscm:.0}"))
        .extra("ec_range", ec_range.to_string())
        .extra("battery_ok", format!("{batt_lvl:.1}"))
        .reading(IsmQuantity::BatteryVolts, f64::from(battery_mv) / 1000.0)
        .extra("battery_mV", battery_mv.to_string())
        .extra("boost", boost.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fineoffset_wh55.c — Fine Offset / Ecowitt WH55 water leak sensor
// ---------------------------------------------------------------------------
pub fn fineoffset_wh55(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0x2d, 0xd4, 0x55];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(pos) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    let bitpos = pos + 24; // start at message type
    if bitpos + 9 * 8 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, bitpos, 12);

    if crc8(0x31, 0x00, &b[..9]) != 0 {
        return Vec::new();
    }

    let channel = (b[1] >> 4) + 1;
    let device_id = (u16::from(b[2]) << 8) | u16::from(b[3]);
    let battery = f64::from(b[4]) * 0.2;
    let raw_value = (u16::from(b[5]) << 8) | u16::from(b[6]);
    let sensitivity = (b[7] >> 7) & 1;
    let alarm = (b[7] >> 6) & 1;

    vec![make("Fineoffset-WH55")
        .device(format!("{device_id:05X}"))
        .extra("channel", channel.to_string())
        .extra("battery_ok", format!("{battery:.1}"))
        .reading(IsmQuantity::BatteryPct, 100.0 * battery)
        .extra("raw_value", raw_value.to_string())
        .extra("sensitivity", sensitivity.to_string())
        .extra("alarm", alarm.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fineoffset_wn34.c — Fine Offset WN34/WN38 temperature sensor
// ---------------------------------------------------------------------------
pub fn fineoffset_wn34(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some(pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let bit_offset = pos + 24;
    if bit_offset + 9 * 8 > row.bits {
        return Vec::new();
    }
    let b = get_bytes(row, bit_offset, 9);

    if b[0] != 0x34 && b[0] != 0x38 {
        return Vec::new();
    }

    let crc = crc8(0x31, 0x00, &b[..7]);
    let chk = (add_bytes(&b[..8]) & 0xff) as u8;
    if crc != b[7] || chk != b[8] {
        return Vec::new();
    }

    let id = (u32::from(b[1]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let temp_raw = ((u16::from(b[4]) & 0x0f) << 12 | u16::from(b[5]) << 4) as i16;
    let sub_type = (b[4] & 0xf0) >> 4;
    let temperature = if sub_type == 4 {
        // WN34D: scale by 10 only.
        f64::from(temp_raw >> 4) * 0.1
    } else {
        // WN34L/WN34S: scale by 10 and offset by 40 C.
        f64::from(temp_raw >> 4) * 0.1 - 40.0
    };

    let battery_mv = i32::from(b[6] & 0x7f) * 20;
    let battery_bars = if battery_mv > 1440 {
        5
    } else if battery_mv > 1380 {
        4
    } else if battery_mv > 1300 {
        3
    } else if battery_mv > 1200 {
        2
    } else {
        1
    };
    let battery_ok = f64::from(battery_bars - 1) * 0.25;

    let model = if b[0] == 0x38 {
        "Fineoffset-WN38"
    } else if sub_type != 4 {
        "Fineoffset-WN34"
    } else {
        "Fineoffset-WN34D"
    };

    vec![make(model)
        .device(format!("{id:x}"))
        .extra("battery_ok", format!("{battery_ok:.1}"))
        .reading(IsmQuantity::BatteryPct, 100.0 * battery_ok)
        .reading(IsmQuantity::BatteryVolts, f64::from(battery_mv) / 1000.0)
        .extra("battery_mV", battery_mv.to_string())
        .reading(IsmQuantity::TempC, temperature)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fineoffset_ws80.c — Fine Offset WS80 weather station
// ---------------------------------------------------------------------------
pub fn fineoffset_ws80(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    if bits < 168 || bits > 240 {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let bit_offset = pos + 24;
    if bit_offset + 18 * 8 > bits {
        return Vec::new();
    }
    let b = get_bytes(row, bit_offset, 18);

    if b[0] != 0x80 {
        return Vec::new();
    }

    let crc = crc8(0x31, 0x00, &b[..17]);
    let chk = (add_bytes(&b[..17]) & 0xff) as u8;
    if crc != 0 || chk != b[17] {
        return Vec::new();
    }

    let id = (u32::from(b[1]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let light_raw = (u16::from(b[4]) << 8) | u16::from(b[5]);
    let light_lux = f64::from(light_raw) * 10.0;
    let battery_mv = i32::from(b[6]) * 20;
    let battery_lvl = if battery_mv < 1400 {
        0
    } else {
        (battery_mv - 1400) / 16
    };
    let flags = b[7];
    let temp_raw = (u16::from(b[7]) & 0x03) << 8 | u16::from(b[8]);
    let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;
    let humidity = b[9];
    let wind_avg = (u16::from(b[7]) & 0x10) << 4 | u16::from(b[10]);
    let wind_dir = (u16::from(b[7]) & 0x20) << 3 | u16::from(b[11]);
    let wind_max = (u16::from(b[7]) & 0x40) << 2 | u16::from(b[12]);
    let uv_index = b[13];
    let unknown = (u16::from(b[14]) << 8) | u16::from(b[15]);

    let mut d = make("Fineoffset-WS80")
        .device(format!("{id:06x}"))
        .extra(
            "battery_ok",
            format!("{:.2}", f64::from(battery_lvl) * 0.01),
        )
        .reading(IsmQuantity::BatteryPct, f64::from(battery_lvl))
        .reading(IsmQuantity::BatteryVolts, f64::from(battery_mv) / 1000.0)
        .extra("battery_mV", battery_mv.to_string())
        .extra("flags", format!("{flags:02x}"));
    if temp_raw != 0x3ff {
        d = d.reading(IsmQuantity::TempC, temp_c);
    }
    if humidity != 0xff {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    if wind_dir != 0x1ff {
        d = d.reading(IsmQuantity::WindDirDeg, f64::from(wind_dir));
    }
    if wind_avg != 0x1ff {
        d = d.reading(IsmQuantity::WindAvgMs, f64::from(wind_avg) * 0.1);
    }
    if wind_max != 0x1ff {
        d = d.reading(IsmQuantity::WindGustMs, f64::from(wind_max) * 0.1);
    }
    if uv_index != 0xff {
        d = d.reading(IsmQuantity::UvIndex, f64::from(uv_index) * 0.1);
    }
    if light_raw != 0xffff {
        d = d.reading(IsmQuantity::LuxLx, light_lux);
    }
    if unknown != 0x3fff {
        d = d.extra("unknown", unknown.to_string());
    }
    d = d.extra("mic", "CRC").raw(&b);
    vec![d]
}

// ---------------------------------------------------------------------------
// fineoffset_ws90.c — Fine Offset WS90 weather station
// ---------------------------------------------------------------------------
pub fn fineoffset_ws90(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    if bits < 168 || bits > 500 {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    let bit_offset = pos + 32;
    if bit_offset + 32 * 8 > bits {
        return Vec::new();
    }

    // Newer firmware appends seven more bytes.
    let len = ((bits - bit_offset) / 8).min(39);
    let mut b = [0u8; 39];
    let v = get_bytes(row, bit_offset, len);
    b[..len].copy_from_slice(&v);

    if b[0] != 0x90 {
        return Vec::new();
    }

    let crc = crc8(0x31, 0x00, &b[..31]);
    let chk = (add_bytes(&b[..31]) & 0xff) as u8;
    if crc != 0 || chk != b[31] {
        return Vec::new();
    }

    // The extension has its own CRC (byte 37) and checksum (byte 38). The frame
    // has no trailer, so the last 1-5 bits are often lost; if the checksum byte
    // is incomplete, accept the extension on its CRC alone.
    let has_ext = len >= 38
        && crc8(0x31, 0x00, &b[..38]) == 0
        && (len < 39 || (add_bytes(&b[..38]) & 0xff) as u8 == b[38]);

    let id = (u32::from(b[1]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let light_raw = (u16::from(b[4]) << 8) | u16::from(b[5]);
    let light_lux = f64::from(light_raw) * 10.0;
    let battery_mv = i32::from(b[6]) * 20;
    let mut battery_lvl = if battery_mv < 1400 {
        0
    } else {
        (battery_mv - 1400) / 16
    };
    let flags = b[7];
    let temp_raw = (u16::from(b[7]) & 0x03) << 8 | u16::from(b[8]);
    let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;
    let humidity = b[9];
    let wind_avg = (u16::from(b[7]) & 0x10) << 4 | u16::from(b[10]);
    let wind_dir = (u16::from(b[7]) & 0x20) << 3 | u16::from(b[11]);
    let wind_max = (u16::from(b[7]) & 0x40) << 2 | u16::from(b[12]);
    let uv_index = b[13];
    let pressure = (u16::from(b[14]) & 0x3f) << 8 | u16::from(b[15]);
    let rain_raw = (u16::from(b[19]) << 8) | u16::from(b[20]);
    let rain_start = (b[16] & 0x10) >> 4;
    let supercap_v = b[21] & 0x3f;
    let rain_state = b[21] >> 6;
    let rain_changes = b[16] >> 4;
    let rain_int_sum = (u32::from(b[16]) & 0x0f) << 16 | u32::from(b[17]) << 8 | u32::from(b[18]);
    let piezo_waves = b[22];
    let piezo_rain = b[23];
    let rain_adc_1 = (u16::from(b[25]) & 0x0f) << 8 | u16::from(b[26]);
    let rain_adc_2 = (u16::from(b[24]) << 4) | u16::from(b[25] >> 4);
    let rain_slope_1 = i32::from(b[28] as i8);
    let rain_slope_2 = i32::from(b[27] as i8);
    let firmware = b[29];
    let temp_raw_ext = if has_ext {
        (u32::from(b[32]) << 6) | u32::from(b[33] >> 2)
    } else {
        0x3fff
    };
    let temp_digit = if has_ext { b[35] & 0x0f } else { 0xf };
    let ult_cfg = if has_ext { i32::from(b[36] >> 5) } else { -1 };
    let ult_status = b[14] >> 6;
    let ult_signal = ((b[7] & 0x80) >> 6) | ((b[7] & 0x08) >> 3);
    let temp_2_raw = if has_ext {
        (u32::from(b[33]) & 0x03) << 12 | u32::from(b[34]) << 4 | u32::from(b[35] >> 4)
    } else {
        0x3fff
    };

    if battery_lvl > 100 {
        battery_lvl = 100;
    }

    let extra = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}------{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[14], b[15], b[16], b[17], b[18], b[22], b[23], b[24], b[25], b[26], b[27], b[28]
    );

    let mut d = make("Fineoffset-WS90")
        .device(format!("{id:06x}"))
        .extra(
            "battery_ok",
            format!("{:.2}", f64::from(battery_lvl) * 0.01),
        )
        .reading(IsmQuantity::BatteryPct, f64::from(battery_lvl))
        .reading(IsmQuantity::BatteryVolts, f64::from(battery_mv) / 1000.0)
        .extra("battery_mV", battery_mv.to_string())
        .reading(IsmQuantity::RainMm, f64::from(rain_raw) * 0.1)
        .extra("rain_start", rain_start.to_string())
        .extra("rain_state", rain_state.to_string())
        .extra("rain_state_changes", rain_changes.to_string())
        .extra("rain_intensity_sum", rain_int_sum.to_string())
        .extra("piezo_waves", piezo_waves.to_string())
        .extra("piezo_rain_waves", piezo_rain.to_string())
        .extra("rain_adc_1", rain_adc_1.to_string())
        .extra("rain_adc_2", rain_adc_2.to_string())
        .extra("rain_adc_slope_1", rain_slope_1.to_string())
        .extra("rain_adc_slope_2", rain_slope_2.to_string())
        .extra("supercap_V", format!("{:.1}", f64::from(supercap_v) * 0.1))
        .extra("firmware", firmware.to_string())
        .extra("flags", format!("{flags:02x}"))
        .extra("ultrasonic_status", ult_status.to_string())
        .extra("ultrasonic_signal", ult_signal.to_string());

    if temp_raw != 0x3ff {
        d = d.reading(IsmQuantity::TempC, temp_c);
        if temp_digit != 0xf {
            d = d.extra(
                "temperature_fine_C",
                format!(
                    "{:.2}",
                    (f64::from(temp_raw) * 10.0 + f64::from(temp_digit) - 4000.0) * 0.01
                ),
            );
        }
    }
    if humidity != 0xff {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    if temp_raw_ext != 0x3fff {
        d = d.extra(
            "temperature_raw_C",
            format!("{:.2}", (f64::from(temp_raw_ext) - 4000.0) * 0.01),
        );
    }
    if temp_2_raw != 0x3fff {
        d = d.extra(
            "temperature_2_C",
            format!("{:.2}", (f64::from(temp_2_raw) - 4000.0) * 0.01),
        );
    }
    if pressure != 0x3fff {
        d = d.reading(IsmQuantity::PressureHpa, f64::from(pressure) * 0.1);
    }
    if wind_dir != 0x1ff {
        d = d.reading(IsmQuantity::WindDirDeg, f64::from(wind_dir));
    }
    if wind_avg != 0x1ff {
        d = d.reading(IsmQuantity::WindAvgMs, f64::from(wind_avg) * 0.1);
    }
    if wind_max != 0x1ff {
        d = d.reading(IsmQuantity::WindGustMs, f64::from(wind_max) * 0.1);
    }
    if uv_index != 0xff {
        d = d.reading(IsmQuantity::UvIndex, f64::from(uv_index) * 0.1);
    }
    if light_raw != 0xffff {
        d = d.reading(IsmQuantity::LuxLx, light_lux);
    }
    if ult_cfg >= 0 {
        d = d.extra("ultrasonic_cfg", ult_cfg.to_string());
    }

    d = d.extra("data", extra).extra("mic", "CRC").raw(&b[..len]);
    vec![d]
}

// ---------------------------------------------------------------------------
// lacrosse_tx22uit.c — LaCrosse TX22U-IT (FSK and OOK variants)
// ---------------------------------------------------------------------------
fn tx22uit_decode(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some(pos) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    let offset = pos + 32;
    if pos >= row.bits {
        return Vec::new();
    }

    let mut size_bits = row.bits.saturating_sub(offset);
    if size_bits > 64 * 8 {
        size_bits = 64 * 8;
    }
    let b = get_bytes(row, offset, size_bits / 8);
    let size = size_bits / 8;

    // Message: ID(1), FLAGS(1), N*quartets(2*N), CRC(1), END(1). A genuine
    // packet is either the 5-quartet acquisition packet or a 1-3 quartet
    // post-acquisition packet; 4 quartets is not a documented format.
    let mut quartets = 0usize;
    for n in (1..=5usize).rev() {
        if n == 4 {
            continue;
        }
        let data_len = 2 + 2 * n;
        if data_len + 2 <= size && crc8(0x31, 0x00, &b[..data_len]) == b[data_len] {
            quartets = n;
            break;
        }
    }
    if quartets == 0 {
        return Vec::new();
    }

    let size = 2 + 2 * quartets + 2;

    let id = b[0];
    let flags = b[1];
    let mut raw_temp: i32 = -1;
    let mut humidity: i32 = -1;
    let mut raw_speed: i32 = -1;
    let mut direction: i32 = -1;
    let mut rain_mm: f64 = -1.0;
    let mut wind_gust_kmh: f64 = -1.0;
    let mut recognized_quartets = 0usize;

    let mut p = 2usize;
    while p < size - 2 {
        match b[p] >> 4 {
            0 => {
                raw_temp = decode_3bcd(&b, p);
                recognized_quartets += 1;
            }
            1 => {
                humidity = decode_3bcd(&b, p);
                recognized_quartets += 1;
            }
            2 => {
                rain_mm = 0.5180 * f64::from(decode_3nybble(&b, p));
                recognized_quartets += 1;
            }
            3 => {
                direction = (f64::from(b[p] & 0x0f) * 22.5) as i32;
                raw_speed = i32::from(b[p + 1]);
                recognized_quartets += 1;
            }
            4 => {
                wind_gust_kmh = f64::from(decode_3nybble(&b, p)) * 0.1;
                recognized_quartets += 1;
            }
            _ => {}
        }
        p += 2;
    }

    if recognized_quartets == 0 {
        return Vec::new();
    }

    let temp_c = f64::from(raw_temp - 400) * 0.1;
    let speed_kmh = f64::from(raw_speed) * 0.1;

    let mut d = make("LaCrosse-TX22UIT")
        .device(format!("{id:02x}"))
        .extra("flags", format!("{flags:02x}"));
    if -40.0 < temp_c && temp_c <= 70.0 {
        d = d.reading(IsmQuantity::TempC, temp_c);
    }
    if humidity > 0 && humidity <= 100 {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    if rain_mm >= 0.0 && rain_mm <= f64::from(0xfff) * 0.5180 {
        d = d.reading(IsmQuantity::RainMm, rain_mm);
    }
    if speed_kmh >= 0.0 && speed_kmh <= 200.0 {
        d = d
            .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
            .extra("wind_avg_km_h", format!("{speed_kmh:.1}"));
    }
    if wind_gust_kmh >= 0.0 && wind_gust_kmh <= 200.0 {
        d = d
            .reading(IsmQuantity::WindGustMs, wind_gust_kmh / 3.6)
            .extra("wind_gust_km_h", format!("{wind_gust_kmh:.1}"));
    }
    if direction >= 0 && direction <= 360 {
        d = d.reading(IsmQuantity::WindDirDeg, f64::from(direction));
    }

    vec![d.extra("mic", "CRC").raw(&b[..size])]
}

pub fn lacrosse_tx22uit(bb: &BitBuffer) -> Vec<Decoded> {
    tx22uit_decode(bb)
}

pub fn lacrosse_tx22uit_ook(bb: &BitBuffer) -> Vec<Decoded> {
    // `OOK_PULSE_PCM` with inverted polarity: `bitbuffer_invert` the rows
    // before running the shared decoder.
    let mut inverted = bb.clone();
    for row in &mut inverted.rows {
        row.invert();
    }
    tx22uit_decode(&inverted)
}

// ---------------------------------------------------------------------------
// lacrosse_tx31u.c — LaCrosse TX31U-IT (WS-1910TWC-IT)
// ---------------------------------------------------------------------------
pub fn lacrosse_tx31u(bb: &BitBuffer) -> Vec<Decoded> {
    const START: [u8; 4] = [0xaa, 0xaa, 0x2d, 0xd4];
    const MIN_LEN_BYTES: usize = 9;
    const MAX_LEN_BYTES: usize = 20;

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let Some(start_pos) = row.find_pattern(&START, 32) else {
        return Vec::new();
    };
    if start_pos >= row.bits {
        return Vec::new();
    }

    let msg_bytes = (row.bits - start_pos) / 8;
    if msg_bytes < MIN_LEN_BYTES || msg_bytes > MAX_LEN_BYTES {
        return Vec::new();
    }

    let msg = get_bytes(row, start_pos, msg_bytes);

    let sensor_id = (u16::from(msg[4]) & 0x0f) << 2 | u16::from(msg[5] >> 6);
    let no_ext_sensor = (msg[5] >> 4) & 1;
    let battery_low = (msg[5] >> 3) & 1;
    let measurements = msg[5] & 0x07;

    let expected_bytes = 6 + usize::from(measurements) * 2 + 1;
    if msg_bytes < expected_bytes {
        return Vec::new();
    }
    let r_crc = msg[expected_bytes - 1];
    let c_crc = crc8(0x31, 0x00, &msg[4..4 + 2 + usize::from(measurements) * 2]);
    if r_crc != c_crc {
        return Vec::new();
    }

    let mut d = make("LaCrosse-TX31UIT")
        .device(sensor_id.to_string())
        .extra("battery_ok", bool_int(battery_low == 0));

    for m in 0..usize::from(measurements) {
        let p = 6 + m * 2;
        let kind = msg[p] >> 4;
        let nib1 = msg[p] & 0x0f;
        let nib2 = msg[p + 1] >> 4;
        let nib3 = msg[p + 1] & 0x0f;
        match kind {
            // TEMP: BCD tenths of a degree C plus the 40 C offset.
            0 => {
                let temp_c =
                    10.0 * f64::from(nib1) + f64::from(nib2) + 0.1 * f64::from(nib3) - 40.0;
                d = d.reading(IsmQuantity::TempC, temp_c);
            }
            // HUMIDITY: BCD percent.
            1 => {
                let humidity = 100 * i32::from(nib1) + 10 * i32::from(nib2) + i32::from(nib3);
                d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
            }
            // RAIN: count of contact closures. Most units have no gauge, so
            // zero is suppressed.
            2 => {
                let raw_rain = i32::from(nib1) << 8 | i32::from(nib2) << 4 | i32::from(nib3);
                if no_ext_sensor == 0 && raw_rain > 0 {
                    d = d.extra("rain", format!("{raw_rain:03x}"));
                }
            }
            // WIND_AVG: direction in 22.5 degree units, speed in 0.1 m/s.
            3 => {
                if no_ext_sensor == 0 {
                    let wind_dir = f64::from(nib1) * 22.5;
                    let wind_avg = f64::from(u16::from(nib2) << 4 | u16::from(nib3)) * 0.1 * 3.6;
                    d = d
                        .reading(IsmQuantity::WindDirDeg, wind_dir)
                        .reading(IsmQuantity::WindAvgMs, wind_avg / 3.6)
                        .extra("wind_avg_km_h", format!("{wind_avg:.1}"));
                }
            }
            // WIND_MAX: first nibble bit 0 marks a lost wind sensor input.
            4 => {
                let wind_input_lost = nib1 & 1;
                if no_ext_sensor == 0 && wind_input_lost == 0 {
                    let wind_max = f64::from(u16::from(nib2) << 4 | u16::from(nib3)) * 0.1 * 3.6;
                    d = d
                        .reading(IsmQuantity::WindGustMs, wind_max / 3.6)
                        .extra("wind_max_km_h", format!("{wind_max:.1}"));
                }
            }
            _ => {}
        }
    }

    vec![d.extra("mic", "CRC").raw(&msg[..expected_bytes])]
}

// ---------------------------------------------------------------------------
// Registry entries
// ---------------------------------------------------------------------------
pub fn entries() -> Vec<Protocol> {
    vec![
        // fineoffset.c: OOK_PULSE_PWM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 160.0,
                ..OokSpec::pwm(500.0, 1500.0, 0.0, 1200.0)
            },
            fineoffset_wh5rb,
        ),
        // fineoffset_wh1050.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pwm(544.0, 1524.0, 0.0, 10520.0)
            },
            fineoffset_wh1050,
        ),
        // fineoffset_wh1050.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(60.0, 0.0, 2500.0)
            },
            tfa_303151,
        ),
        // fineoffset_wh1080.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pwm(544.0, 1524.0, 0.0, 2800.0)
            },
            fineoffset_wh1080,
        ),
        // fineoffset_wh1080.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 5800.0)
            },
            fineoffset_wh1080_fsk,
        ),
        // fineoffset_wh31l.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(56.0, 0.0, 1000.0)
            },
            fineoffset_wh31l,
        ),
        // fineoffset_wh43.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 2500.0)
            },
            fineoffset_wh43,
        ),
        // fineoffset_wh45.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 2500.0)
            },
            fineoffset_wh45,
        ),
        // fineoffset_wh46.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 2500.0)
            },
            fineoffset_wh46,
        ),
        // fineoffset_wh52.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 5000.0)
            },
            fineoffset_wh52,
        ),
        // fineoffset_wh55.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(60.0, 0.0, 2500.0)
            },
            fineoffset_wh55,
        ),
        // fineoffset_wn34.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 2500.0)
            },
            fineoffset_wn34,
        ),
        // fineoffset_ws80.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 1500.0)
            },
            fineoffset_ws80,
        ),
        // fineoffset_ws90.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 3000.0)
            },
            fineoffset_ws90,
        ),
        // lacrosse_tx22uit.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(116.0, 0.0, 5900.0)
            },
            lacrosse_tx22uit,
        ),
        // lacrosse_tx22uit.c: OOK_PULSE_PCM (inverted polarity)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(120.0, 0.0, 5000.0)
            },
            lacrosse_tx22uit_ook,
        ),
        // lacrosse_tx31u.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(116.0, 0.0, 20000.0)
            },
            lacrosse_tx31u,
        ),
    ]
}
