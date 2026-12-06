//! Batch 29 of the native rtl_433 device port.
//!
//! The LaCrosse family: the "IT+" FSK/PCM transmitters (`lacrosse_tx34`,
//! `lacrosse_tx35`), the LTV-WR1 multi sensor and the WS6868 pair, plus the
//! older WS7000/WS2500 PWM sensors and the WS-2310/WS-3600 station. It closes
//! with the TFA Dostmann 30.3196 Manchester sensor. Each function follows the
//! corresponding `src/devices/*.c` callback; the section comments name the
//! upstream file.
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

/// A lowercase hex string with no separators (`sprintf("%02x")` in a loop).
fn hex_compact(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// rtl_433's `bitbuffer_manchester_decode`: `01` is a one and `10` a zero, and
/// a pair of equal chips ends the frame.
fn manchester_decode_strict(row: &BitRow, start: usize, max_bits: usize) -> BitRow {
    let mut out = BitRow::new();
    let mut end = row.bits;
    if max_bits != 0 && end > start + max_bits * 2 {
        end = start + max_bits * 2;
    }
    let mut ipos = start;
    while ipos < end {
        let a = row.get_bit(ipos);
        let b = row.get_bit(ipos + 1);
        ipos += 2;
        if a == b {
            break;
        }
        out.push_bit(b);
    }
    out
}

/// rtl_433's `extract_nibbles_4b1s`: 4 data bits MSB first followed by a
/// stuff bit that must be one.
fn extract_nibbles_4b1s(row: &BitRow, offset: usize, num_bits: usize, dst: &mut [u8]) -> usize {
    let mut ret = 0usize;
    let mut pos = offset;
    let mut left = num_bits;
    while left >= 5 && ret < dst.len() {
        let mut bits = 0u16;
        for i in 0..5 {
            bits = (bits << 1) | u16::from(row.get_bit(pos + i));
        }
        if bits & 1 != 1 {
            break; // stuff-bit error
        }
        dst[ret] = ((bits >> 1) & 0xf) as u8;
        ret += 1;
        pos += 5;
        left -= 5;
    }
    ret
}

/// rtl_433's `reflect4`: reverse the low four bits.
fn reflect4(x: u8) -> u8 {
    reverse_bits(u64::from(x & 0x0f), 4) as u8
}

// ---------------------------------------------------------------------------
// lacrosse_tx34.c — LaCrosse TX34-IT rain gauge
// ---------------------------------------------------------------------------
pub fn lacrosse_tx34(bb: &BitBuffer) -> Vec<Decoded> {
    // 20 bits preamble (shifted left): 1010b 0x2DD4
    const PREAMBLE: [u8; 3] = [0xa2, 0xdd, 0x40];

    let mut out = Vec::new();
    for row in &bb.rows {
        let Some(found) = row.find_pattern(&PREAMBLE, 20) else {
            continue;
        };
        let start_pos = found + 20;
        if start_pos + 40 > row.bits {
            continue;
        }

        let b = get_bytes(row, start_pos, 5);

        let r_crc = b[4];
        let c_crc = crc8(0x31, 0x00, &b[..4]);
        if r_crc != c_crc {
            continue;
        }

        // Only the rain gauge model is handled here.
        if (b[0] & 0xf0) >> 4 != 5 {
            continue;
        }

        let sensor_id = (u16::from(b[0] & 0x0f) << 2) | u16::from(b[1] >> 6);
        let new_batt = (b[1] & 0x20) >> 5;
        let low_batt = (b[1] & 0x10) >> 4;
        let rain_tick = (u16::from(b[2]) << 8) | u16::from(b[3]);
        let rain_mm = f64::from(rain_tick) * 0.222;

        out.push(
            make("LaCrosse-TX34IT")
                .device(sensor_id.to_string())
                .extra("battery_ok", bool_int(low_batt == 0))
                .extra("newbattery", new_batt.to_string())
                .reading(IsmQuantity::RainMm, rain_mm)
                .extra("rain_raw", rain_tick.to_string())
                .extra("mic", "CRC")
                .raw(&b),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// lacrosse_tx35.c — LaCrosse TX29-IT / TX35DTH-IT (and TFA 30.3155/30.3159)
// ---------------------------------------------------------------------------
fn lacrosse_it(bb: &BitBuffer, device29or35: u8) -> Vec<Decoded> {
    // 4 bits of preamble, sync word 2dd4, sensor model 9: 24 bit
    const PREAMBLE: [u8; 3] = [0xa2, 0xdd, 0x49];

    let mut out = Vec::new();
    for row in &bb.rows {
        let Some(start_pos) = row.find_pattern(&PREAMBLE, 24) else {
            continue;
        };

        // Remove preamble and keep only five octets.
        let b = get_bytes(row, start_pos + 20, 5);

        let r_crc = b[4];
        let c_crc = crc8(0x31, 0x00, &b[..4]);
        if r_crc != c_crc {
            continue;
        }

        let mut sensor_id = (u16::from(b[0] & 0x0f) << 2) | u16::from(b[1] >> 6);
        let temp_c = 10.0 * f64::from(b[1] & 0x0f)
            + f64::from((b[2] >> 4) & 0x0f)
            + 0.1 * f64::from(b[2] & 0x0f)
            - 40.0;
        let new_batt = (b[1] >> 5) & 1;
        let battery_low = b[3] >> 7;
        let humidity = b[3] & 0x7f;

        // 0x6a: no humidity sensor; 0x7d: second (probe) temperature channel.
        let no_humidity = humidity == 0x6a || humidity == 0x7d;
        if humidity == 0x7d {
            sensor_id += 0x40;
        }

        let model = if device29or35 == 29 {
            "LaCrosse-TX29IT"
        } else {
            "LaCrosse-TX35DTHIT"
        };

        let mut d = make(model)
            .device(sensor_id.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .extra("newbattery", new_batt.to_string())
            .reading(IsmQuantity::TempC, temp_c);
        if !no_humidity {
            d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
        }
        out.push(d.extra("mic", "CRC").raw(&b));
    }
    out
}

pub fn lacrosse_tx29(bb: &BitBuffer) -> Vec<Decoded> {
    lacrosse_it(bb, 29)
}

pub fn lacrosse_tx35(bb: &BitBuffer) -> Vec<Decoded> {
    lacrosse_it(bb, 35)
}

// ---------------------------------------------------------------------------
// lacrosse_wr1.c — LaCrosse Technology View LTV-WR1 multi sensor
// ---------------------------------------------------------------------------
pub fn lacrosse_wr1(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xd2, 0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if !(120..=156).contains(&row.bits) {
        return Vec::new();
    }

    let Some(offset) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    let offset = offset + 32;
    let b = get_bytes(row, offset, 11);

    if crc8(0x31, 0x00, &b) != 0 {
        return Vec::new();
    }

    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let flags = b[3] & 0xf1; // masks off seq bits
    let seq = (b[3] & 0x0e) >> 1;
    let raw_wind = (u16::from(b[4]) << 4) | u16::from((b[5] & 0xf0) >> 4);
    let direction = (u16::from(b[5] & 0x0f) << 8) | u16::from(b[6]);
    let raw_rain1 = (u16::from(b[7]) << 4) | u16::from((b[8] & 0xf0) >> 4);
    let raw_rain2 = (u16::from(b[8] & 0x0f) << 8) | u16::from(b[9]);

    let speed_kmh = f64::from(raw_wind) * 0.1;
    if speed_kmh < 0.0 || speed_kmh > 200.0 || direction > 360 {
        return Vec::new();
    }

    vec![make("LaCrosse-WR1")
        .device(format!("{id:06x}"))
        .extra("seq", seq.to_string())
        .extra("flags", flags.to_string())
        .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
        .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
        .reading(IsmQuantity::WindDirDeg, f64::from(direction))
        .extra("rain1", format!("{raw_rain1:03x}"))
        .extra("rain2", format!("{raw_rain2:03x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// lacrosse_ws6868.c — LaCrosse WS6868 TX232TH-LCD / TX231RW
// ---------------------------------------------------------------------------
const WS6868_PREAMBLE: [u8; 4] = [0xd2, 0xaa, 0x2d, 0xd4];
const WS6868_PREAMBLE_BITLEN: usize = 32;

/// The common header: ID:24h BAT:1b TEST:1b CHANNEL:2b COUNTER:3b ?:1b.
fn ws6868_parse_header(b: &[u8]) -> (u32, bool, u8, u8, u8) {
    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let battery_low = (b[3] >> 7) & 1 != 0;
    let test = (b[3] >> 6) & 1;
    let channel = (b[3] >> 4) & 3;
    let counter = (b[3] >> 1) & 7;
    (id, battery_low, test, channel, counter)
}

pub fn lacrosse_ws6868_tx232th(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let Some(pos) = row.find_pattern(&WS6868_PREAMBLE, WS6868_PREAMBLE_BITLEN) else {
        return Vec::new();
    };
    let pos = pos + WS6868_PREAMBLE_BITLEN;

    if row.bits - pos < 64 {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 8);
    if crc8(0x31, 0x00, &b[..7]) != b[7] {
        return Vec::new();
    }

    let (id, battery_low, test, channel, counter) = ws6868_parse_header(&b);

    let temp_raw = (u16::from(b[4]) << 4) | u16::from(b[5] >> 4);
    let humidity = (u16::from(b[5] & 0x0f) << 8) | u16::from(b[6]);
    let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;

    vec![make("LaCrosse-TX232TH")
        .device(format!("{id:06x}"))
        .extra("channel", (channel + 1).to_string())
        .extra("battery_ok", bool_int(!battery_low))
        .extra("test", test.to_string())
        .extra("counter", counter.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn lacrosse_ws6868_tx231rw(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let Some(pos) = row.find_pattern(&WS6868_PREAMBLE, WS6868_PREAMBLE_BITLEN) else {
        return Vec::new();
    };
    let pos = pos + WS6868_PREAMBLE_BITLEN;

    if row.bits - pos < 96 {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 12);
    let crc = crc8(0x31, 0x00, &b[..10]);
    let checksum = (add_bytes(&b[..11]) & 0xff) as u8;
    if crc != b[10] || checksum != b[11] {
        return Vec::new();
    }

    let (id, battery_low, test, channel, counter) = ws6868_parse_header(&b);
    let data_raw = hex_compact(&b[4..10]);

    vec![make("LaCrosse-TX231RW")
        .device(format!("{id:06x}"))
        .extra("channel", (channel + 1).to_string())
        .extra("battery_ok", bool_int(!battery_low))
        .extra("test", test.to_string())
        .extra("counter", counter.to_string())
        .extra("data_raw", data_raw)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// lacrosse_ws7000.c — LaCrosse/ELV/Conrad WS7000/WS2500 weather sensors
// ---------------------------------------------------------------------------
fn lacrosse_ws7000_decode(row: &BitRow) -> Option<Decoded> {
    // Data nibbles by sensor type.
    const DATA_SIZE: [usize; 6] = [3, 6, 3, 6, 10, 7];
    const PREAMBLE: [u8; 1] = [0x01]; // 8 bits

    let found = row.find_pattern(&PREAMBLE, 8)?;
    let start_pos = found + 8;
    if start_pos >= row.bits {
        return None;
    }

    let max_bits = (14 * 5).min(row.bits - start_pos);
    let mut b = [0u8; 14];
    let len = extract_nibbles_4b1s(row, start_pos, max_bits, &mut b);
    if len < 7 {
        // At least type, addr, 3 data, xor and add nibbles are needed.
        return None;
    }

    for v in b[..len].iter_mut() {
        *v = reflect4(*v);
    }

    let sensor_type = b[0];
    let addr = b[1] & 0x7;
    let id = (u16::from(sensor_type) << 4) | u16::from(addr);

    if sensor_type > 5 {
        return None;
    }

    let data_len = DATA_SIZE[usize::from(sensor_type)];
    if len < data_len {
        return None;
    }

    // XOR checksum over every nibble before the final add-checksum nibble.
    if xor_bytes(&b[..len - 1]) != 0 {
        return None;
    }
    // Add checksum: sum of all nibbles + 5, masked to a nibble.
    if ((add_bytes(&b[..len - 1]) + 5) & 0xf) != u32::from(b[len - 1]) {
        return None;
    }

    let sign = if b[1] & 0x8 != 0 { -1.0 } else { 1.0 };
    let temperature = (f64::from(b[4]) * 10.0 + f64::from(b[3]) + f64::from(b[2]) * 0.1) * sign;
    let humidity = (f64::from(b[7]) * 10.0 + f64::from(b[6]) + f64::from(b[5]) * 0.1) as i32;

    let d = match sensor_type {
        // WS7000-27/28 thermometers.
        0 => make("LaCrosse-WS700027")
            .device(id.to_string())
            .extra("channel", addr.to_string())
            .reading(IsmQuantity::TempC, temperature)
            .extra("mic", "CHECKSUM")
            .raw(&b[..len]),
        // WS7000-22/25 thermo/humidity sensors.
        1 => make("LaCrosse-WS700022")
            .device(id.to_string())
            .extra("channel", addr.to_string())
            .reading(IsmQuantity::TempC, temperature)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .extra("mic", "CHECKSUM")
            .raw(&b[..len]),
        // WS7000-16 rain sensor.
        2 => {
            let rain = (i32::from(b[4]) << 8) | (i32::from(b[3]) << 4) | i32::from(b[2]);
            make("LaCrosse-WS700016")
                .device(id.to_string())
                .extra("channel", addr.to_string())
                .reading(IsmQuantity::RainMm, f64::from(rain) * 0.3)
                .extra("mic", "CHECKSUM")
                .raw(&b[..len])
        }
        // WS7000-15 wind sensor.
        3 => {
            let speed = f64::from(b[4]) * 10.0 + f64::from(b[3]) + f64::from(b[2]) * 0.1;
            let direction = f64::from((b[7] >> 2) * 100) + f64::from(b[6]) * 10.0 + f64::from(b[5]);
            let deviation = f64::from(b[7] & 0x3) * 22.5;
            make("LaCrosse-WS700015")
                .device(id.to_string())
                .extra("channel", addr.to_string())
                .reading(IsmQuantity::WindAvgMs, speed / 3.6)
                .extra("wind_avg_km_h", format!("{speed:.1}"))
                .reading(IsmQuantity::WindDirDeg, direction)
                .extra("wind_dev_deg", format!("{deviation:.1}"))
                .extra("mic", "CHECKSUM")
                .raw(&b[..len])
        }
        // WS7000-20 thermo/humidity/barometer sensor.
        4 => {
            let pressure = i32::from(b[10]) * 100 + i32::from(b[9]) * 10 + i32::from(b[8]) + 200;
            make("LaCrosse-WS700020")
                .device(id.to_string())
                .extra("channel", addr.to_string())
                .reading(IsmQuantity::TempC, temperature)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::PressureHpa, f64::from(pressure))
                .extra("mic", "CHECKSUM")
                .raw(&b[..len])
        }
        // WS2500-19 brightness sensor.
        _ => {
            let mut brightness = u64::from(b[4]) * 100 + u64::from(b[3]) * 10 + u64::from(b[2]);
            let b_exponent = b[5]; // 10^exp
            let exposition = i32::from(b[8]) * 100 + i32::from(b[7]) * 10 + i32::from(b[6]);
            for _ in 0..b_exponent {
                brightness = brightness.wrapping_mul(10);
            }
            make("LaCrosse-WS250019")
                .device(id.to_string())
                .extra("channel", addr.to_string())
                .reading(IsmQuantity::LuxLx, brightness as f64)
                .extra("exposure_mins", exposition.to_string())
                .extra("mic", "CHECKSUM")
                .raw(&b[..len])
        }
    };

    Some(d)
}

pub fn lacrosse_ws7000(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    lacrosse_ws7000_decode(row).into_iter().collect()
}

// ---------------------------------------------------------------------------
// lacrossews.c — LaCrosse WS-2310 / WS-3600 weather station
// ---------------------------------------------------------------------------
pub fn lacrossews(bb: &BitBuffer) -> Vec<Decoded> {
    const BITLEN: usize = 52;

    let mut out = Vec::new();
    for row in &bb.rows {
        if row.bits != BITLEN {
            continue;
        }
        let first = get_byte(row, 0);
        if first != 0x09 && first != 0x06 {
            continue;
        }

        // Split the row into nibbles while computing parity and checksum.
        let mut nib = [0u8; 13];
        let mut parity = 0u8;
        for i in 0..BITLEN {
            let bit = row.get_bit(i);
            nib[i / 4] |= bit << (3 - (i % 4));
            if i == 9 || (27..=39).contains(&i) {
                parity += bit;
            }
        }

        let mut checksum = 0u8;
        for v in &nib[..12] {
            checksum = checksum.wrapping_add(*v);
        }
        checksum &= 0x0f;

        let checksum_ok = nib[7] == (nib[10] ^ 0xf)
            && nib[8] == (nib[11] ^ 0xf)
            && (parity & 1) == 1
            && checksum == nib[12];
        if !checksum_ok {
            continue;
        }

        let ws_id = (nib[0] << 4) + nib[1];
        let msg_type = ((nib[2] >> 1) & 0x4) + (nib[2] & 0x3);
        let sensor_id = (nib[3] << 4) + nib[4];
        let msg_value_bcd = u32::from(nib[7]) * 100 + u32::from(nib[8]) * 10 + u32::from(nib[9]);
        let msg_value_bcd2 = u32::from(nib[7]) * 10 + u32::from(nib[8]);
        let msg_value_bin = u32::from(nib[7]) * 256 + u32::from(nib[8]) * 16 + u32::from(nib[9]);

        let model = if ws_id == 0x6 {
            "LaCrosse-WS3600"
        } else {
            "LaCrosse-WS2310"
        };

        let d = match msg_type {
            // Temperature
            0 => {
                let temp_c = if ws_id == 0x6 {
                    (f64::from(msg_value_bcd) - 400.0) * 0.1
                } else {
                    (f64::from(msg_value_bcd) - 300.0) * 0.1
                };
                make(model)
                    .device(sensor_id.to_string())
                    .reading(IsmQuantity::TempC, temp_c)
            }
            // Humidity
            1 => {
                if nib[7] == 0xa && nib[8] == 0xa {
                    continue;
                }
                make(model)
                    .device(sensor_id.to_string())
                    .reading(IsmQuantity::HumidityPct, f64::from(msg_value_bcd2))
            }
            // Rain
            2 => make(model)
                .device(sensor_id.to_string())
                .reading(IsmQuantity::RainMm, 0.5180 * f64::from(msg_value_bin)),
            // Wind and Gust
            3 | 7 => {
                let wind_dir = f64::from(nib[9]) * 22.5;
                let wind_spd = (f64::from(nib[7]) * 16.0 + f64::from(nib[8])) * 0.1;
                if nib[7] == 0xf && nib[8] == 0xe {
                    continue;
                }
                let d = make(model)
                    .device(sensor_id.to_string())
                    .reading(IsmQuantity::WindDirDeg, wind_dir);
                if msg_type == 3 {
                    d.reading(IsmQuantity::WindAvgMs, wind_spd)
                } else {
                    d.reading(IsmQuantity::WindGustMs, wind_spd)
                }
            }
            // Unknown data type: upstream counts an event but reports nothing.
            _ => continue,
        };

        out.push(d);
    }
    out
}

// ---------------------------------------------------------------------------
// tfa_30_3196.c — TFA Dostmann 30.3196 T/H outdoor sensor
// ---------------------------------------------------------------------------
pub fn tfa_303196(bb: &BitBuffer) -> Vec<Decoded> {
    // 12 bit preamble + 4 bit data
    const PREAMBLE: [u8; 2] = [0x55, 0x56];

    let Some(row) = repeated_row(bb, 2, 48 * 2 + 12) else {
        return Vec::new();
    };

    let Some(pos) = row.find_pattern(&PREAMBLE, 16) else {
        return Vec::new();
    };
    let start = pos + 12; // skip preamble

    if row.bits < start + 48 * 2 {
        return Vec::new();
    }

    let decoded = manchester_decode_strict(row, start, 48);
    if decoded.bits < 48 {
        return Vec::new();
    }

    let b = row_bytes(&decoded, 6);
    if b[0] != 0xa8 {
        return Vec::new();
    }

    let digest = (u16::from(b[4]) << 8) | u16::from(b[5]);
    let chk = lfsr_digest16(&b[..4], 0x8810, 0x22d0) ^ digest;

    let channel = (b[1] >> 4) + 1;
    let temp_raw = (u16::from(b[1] & 0x0f) << 8) | u16::from(b[2]);
    let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;
    let battery_low = b[3] >> 7;
    let humidity = b[3] & 0x7f;

    vec![make("TFA-303196")
        .device(chk.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "missing")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// Registry entries
// ---------------------------------------------------------------------------
pub fn entries() -> Vec<Protocol> {
    vec![
        // lacrosse_tx34.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 4000.0)
            },
            lacrosse_tx34,
        ),
        // lacrosse_tx35.c: FSK_PULSE_PCM (TX29-IT)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(55.0, 0.0, 4000.0)
            },
            lacrosse_tx29,
        ),
        // lacrosse_tx35.c: FSK_PULSE_PCM (TX35DTH-IT)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(105.0, 0.0, 4000.0)
            },
            lacrosse_tx35,
        ),
        // lacrosse_wr1.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(104.0, 0.0, 9600.0)
            },
            lacrosse_wr1,
        ),
        // lacrosse_ws6868.c: FSK_PULSE_PCM (TX232TH-LCD)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 2000.0)
            },
            lacrosse_ws6868_tx232th,
        ),
        // lacrosse_ws6868.c: FSK_PULSE_PCM (TX231RW)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(58.0, 0.0, 2000.0)
            },
            lacrosse_ws6868_tx231rw,
        ),
        // lacrosse_ws7000.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pwm(400.0, 800.0, 0.0, 1100.0)
            },
            lacrosse_ws7000,
        ),
        // lacrossews.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pwm(368.0, 1464.0, 0.0, 8000.0)
            },
            lacrossews,
        ),
        // tfa_30_3196.c: FSK_PULSE_MANCHESTER_ZEROBIT
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 60.0,
                ..OokSpec::manchester(245.0, 22000.0)
            },
            tfa_303196,
        ),
    ]
}
