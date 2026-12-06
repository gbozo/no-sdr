//! Batch 9 of the native rtl_433 device port.
//!
//! These are the FSK-PCM weather sensors and the two OOK/FSK utility devices
//! from the upstream device list (`ambientweather_wh31e` … `cavius`). Each
//! function follows the corresponding `src/devices/*.c` callback closely; the
//! section comments name the upstream file. Disabled upstream devices
//! (`.disabled = 1`) are ported too, since the registry does not model the
//! flag.
//!
//! No device in this batch uses an unsupported modulation, so nothing is
//! skipped.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, BitRow, OokSpec};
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

/// Convert a Fahrenheit reading to the report's Celsius unit.
fn f_to_c(temp_f: f64) -> f64 {
    (temp_f - 32.0) / 1.8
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

/// `%02x`-concatenated bytes, the way the decoders report an `extra` blob.
fn hex_join(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

/// A fixed-point list, for the upstream `DATA_ARRAY` fields.
fn fmt_list(values: &[f64], decimals: usize) -> String {
    let parts: Vec<String> = values
        .iter()
        .map(|v| format!("{:.*}", decimals, v))
        .collect();
    format!("[{}]", parts.join(", "))
}

/// rtl_433's `crc8le`: reflected CRC-8, LSB-first.
fn crc8le(message: &[u8], polynomial: u8, init: u8) -> u8 {
    let mut remainder = reverse8(init);
    let poly = reverse8(polynomial);
    for &byte in message {
        remainder ^= byte;
        for _ in 0..8 {
            remainder = if remainder & 1 != 0 {
                (remainder >> 1) ^ poly
            } else {
                remainder >> 1
            };
        }
    }
    remainder
}

/// rtl_433's `crc16lsb`: reflected CRC-16, LSB-first.
fn crc16lsb(message: &[u8], polynomial: u16, init: u16) -> u16 {
    let mut remainder = init;
    for &byte in message {
        remainder ^= u16::from(byte);
        for _ in 0..8 {
            remainder = if remainder & 1 != 0 {
                (remainder >> 1) ^ polynomial
            } else {
                remainder >> 1
            };
        }
    }
    remainder
}

/// The reflected CRC-32 (poly 0x04c11db7, init/xorout 0xffffffff) used by the
/// TFA 30.390x sensors.
fn crc32_le(message: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in message {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}

// ---------------------------------------------------------------------------
// ambientweather_wh31e.c — Ambient Weather WH31E/WH31B, EcoWitt WH40/WN20/WS68
// ---------------------------------------------------------------------------
pub fn ambientweather_wh31e(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    let mut out = Vec::new();
    for row in &bb.rows {
        let Some(start) = row.find_pattern(&PREAMBLE, 24) else {
            continue;
        };
        let b = get_bytes(row, start + 24, 18);

        match b[0] {
            // WH31E / WH31B thermo-hygrometer.
            0x30 | 0x37 => {
                if crc8(0x31, 0x00, &b[..6]) != 0 {
                    continue;
                }
                if (add_bytes(&b[..6]) as u8).wrapping_sub(b[6]) != 0 {
                    continue;
                }

                let id = b[1];
                let batt_low = (b[2] & 0x04) >> 2;
                let channel = ((b[2] & 0x70) >> 4) + 1;
                let temp_raw = (u16::from(b[2] & 0x03) << 8) | u16::from(b[3]);
                let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;
                let model = if b[0] == 0x30 {
                    "AmbientWeather-WH31E"
                } else {
                    "AmbientWeather-WH31B"
                };

                out.push(
                    make(model)
                        .device(id.to_string())
                        .extra("channel", channel.to_string())
                        .extra("battery_ok", bool_int(batt_low == 0))
                        .reading(IsmQuantity::TempC, temp_c)
                        .reading(IsmQuantity::HumidityPct, f64::from(b[4]))
                        .extra("data", hex_join(&b[6..11]))
                        .extra("mic", "CRC")
                        .raw(&b),
                );
            }
            // WH31E (and others) RCC time packet.
            0x52 => {
                if crc8(0x31, 0x00, &b[..10]) != 0 {
                    continue;
                }
                if (add_bytes(&b[..10]) as u8).wrapping_sub(b[10]) != 0 {
                    continue;
                }

                let year = i32::from(((b[3] & 0xf0) >> 4) * 10 + (b[3] & 0x0f)) + 2000;
                let month = i32::from(((b[4] & 0x10) >> 4) * 10 + (b[4] & 0x0f));
                let day = i32::from(((b[5] & 0x30) >> 4) * 10 + (b[5] & 0x0f));
                let hours = i32::from(((b[6] & 0x30) >> 4) * 10 + (b[6] & 0x0f));
                let minutes = i32::from(((b[7] & 0x70) >> 4) * 10 + (b[7] & 0x0f));
                let seconds = i32::from(((b[8] & 0x70) >> 4) * 10 + (b[8] & 0x0f));
                let clock =
                    format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}Z");

                out.push(
                    make("AmbientWeather-WH31E")
                        .device(b[1].to_string())
                        .extra("data", b[2].to_string())
                        .extra("radio_clock", clock)
                        .extra("mic", "CRC")
                        .raw(&b),
                );
            }
            // WH40 rain gauge.
            0x40 => {
                if crc8(0x31, 0x00, &b[..8]) != 0 {
                    continue;
                }
                if (add_bytes(&b[..8]) as u8).wrapping_sub(b[8]) != 0 {
                    continue;
                }

                let id =
                    ((u32::from(b[1]) & 0x0f) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
                let battery_v = b[4] & 0x1f;
                let battery_lvl = if battery_v <= 9 {
                    0
                } else {
                    (100 * (i32::from(battery_v) - 9) / 6).min(100)
                };
                let rain_raw = (u16::from(b[5]) << 8) | u16::from(b[6]);

                let mut d = make("EcoWitt-WH40")
                    .device(format!("{id:05x}"))
                    .reading(IsmQuantity::RainMm, f64::from(rain_raw) * 0.1)
                    .extra("data", hex_join(&b[9..14]))
                    .extra("mic", "CRC")
                    .raw(&b);
                if battery_v != 0 {
                    d = d
                        .extra("battery_V", format!("{:.1}", f64::from(battery_v) * 0.1))
                        .extra(
                            "battery_ok",
                            format!("{:.2}", f64::from(battery_lvl) * 0.01),
                        );
                }
                out.push(d);
            }
            // WN20 rain gauge.
            0x20 => {
                if crc8(0x31, 0x00, &b[..9]) != 0 {
                    continue;
                }
                if (add_bytes(&b[..9]) as u8).wrapping_sub(b[9]) != 0 {
                    continue;
                }

                let id = (u16::from(b[2]) << 8) | u16::from(b[3]);
                let battery_raw = b[4];
                let battery_v = f64::from(battery_raw) * 0.02;
                let battery_lvl = if battery_raw <= 90 {
                    0
                } else {
                    (100 * (i32::from(battery_raw) - 90) / 60).min(100)
                };
                let rain_raw = (u16::from(b[5]) << 8) | u16::from(b[6]);

                out.push(
                    make("EcoWitt-WN20")
                        .device(id.to_string())
                        .extra("battery_V", format!("{battery_v:.2}"))
                        .extra("battery_ok", bool_int(battery_lvl > 0))
                        .extra("battery_pct", battery_lvl.to_string())
                        .reading(IsmQuantity::RainMm, f64::from(rain_raw) * 0.1)
                        .extra("data", hex_join(&b[10..15]))
                        .extra("mic", "CRC")
                        .raw(&b),
                );
            }
            // WS68 anemometer with LUX and UVI.
            0x68 => {
                if crc8(0x31, 0x00, &b[..15]) != 0 {
                    continue;
                }
                if (add_bytes(&b[..15]) as u8).wrapping_sub(b[15]) != 0 {
                    continue;
                }

                let id = (u16::from(b[2]) << 8) | u16::from(b[3]);
                let lux_raw = (u32::from(b[4]) << 8) | u32::from(b[5]);
                let light_lux = lux_raw * 10;
                let batt = b[6];
                let wspeed = (u16::from(b[7] & 0x10) << 4) | u16::from(b[10]);
                let wdir = (u16::from(b[7] & 0x20) << 3) | u16::from(b[11]);
                let wgust = (u16::from(b[7] & 0x40) << 2) | u16::from(b[12]);
                let uvindex = (f64::from(b[13]) * 0.1) as i32;
                let data = format!("{:02x}{:01x}", b[16], b[17] >> 4);

                out.push(
                    make("EcoWitt-WS68")
                        .device(id.to_string())
                        .extra("battery_raw", batt.to_string())
                        .extra("battery_ok", bool_int(batt > 0x20))
                        .reading(IsmQuantity::LuxLx, f64::from(light_lux))
                        .reading(IsmQuantity::WindAvgMs, f64::from(wspeed) * 0.1 / 3.6)
                        .reading(IsmQuantity::WindGustMs, f64::from(wgust) * 0.1 / 3.6)
                        .reading(IsmQuantity::UvIndex, f64::from(uvindex))
                        .reading(IsmQuantity::WindDirDeg, f64::from(wdir))
                        .extra("wind_avg_km_h", format!("{:.1}", f64::from(wspeed) * 0.1))
                        .extra("wind_max_km_h", format!("{:.1}", f64::from(wgust) * 0.1))
                        .extra("data", data)
                        .extra("mic", "CRC")
                        .raw(&b),
                );
            }
            _ => {}
        }
    }

    out
}

// ---------------------------------------------------------------------------
// archos_tbh.c — TBH Archos weather / power sensor
// ---------------------------------------------------------------------------
pub fn archos_tbh(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xaa, 0xd3, 0x91, 0xd3, 0x91];
    const INFO: [u8; 16] = [
        0x19, 0xf8, 0x28, 0x30, 0x6d, 0x0c, 0x94, 0x54, 0x22, 0xf2, 0x37, 0xc9, 0x66, 0xa3, 0x97,
        0x57,
    ];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 12 * 8 {
        return Vec::new();
    }

    let Some(start) = row.find_pattern(&PREAMBLE, 48) else {
        return Vec::new();
    };

    let len_byte = get_byte(row, start + 48);
    if len_byte > 60 {
        return Vec::new();
    }
    let len = usize::from(len_byte);

    let mut frame = [0u8; 63];
    frame[0] = len_byte;
    let body = get_bytes(row, start + 56, len + 2);
    frame[1..1 + len + 2].copy_from_slice(&body);

    let crc = crc16(0x8005, 0xffff, &frame[..len + 1]);
    let received = (u16::from(frame[len + 1]) << 8) | u16::from(frame[len + 2]);
    if received != crc {
        return Vec::new();
    }

    let mut payload = [0u8; 62];
    payload[0] = frame[1] ^ INFO[0];
    for i in 1..len {
        payload[i] = frame[i] ^ frame[i + 1] ^ INFO[i % INFO.len()];
    }

    if len < 5 {
        return Vec::new();
    }

    let frame_type = payload[4];
    let id = u32::from(payload[0])
        | (u32::from(payload[1]) << 8)
        | (u32::from(payload[2]) << 16)
        | (u32::from(payload[3]) << 24);

    match frame_type {
        // Raw power data.
        1 => {
            if len < 14 {
                return Vec::new();
            }
            payload[4] = (len - 4) as u8;
            let c = crc8(0x07, 0x00, &payload[4..len - 1]);
            if c != payload[len - 1] {
                return Vec::new();
            }

            let idx = (i32::from(payload[6]) << 16)
                | (i32::from(payload[7]) << 8)
                | i32::from(payload[8]);
            let ts = (i32::from(payload[9]) << 16)
                | (i32::from(payload[10]) << 8)
                | i32::from(payload[11]);
            let max_power = (i32::from(payload[12]) << 8) | i32::from(payload[13]);

            vec![make("Archos-TBH")
                .device(format!("{id:08X}"))
                .extra("power_idx", idx.to_string())
                .extra("power_max", max_power.to_string())
                .extra("timestamp", (ts / 8).to_string())
                .extra("mic", "CRC")
                .raw(&payload[..len])]
        }
        // Temperature and humidity.
        2 => {
            if len < 8 {
                return Vec::new();
            }
            let temp_raw = i32::from(payload[6]) << 8 | i32::from(payload[5]);
            let temp_c = f64::from(temp_raw - 2732) * 0.1;

            vec![make("Archos-TBH")
                .device(format!("{id:08X}"))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(payload[7]))
                .extra("mic", "CRC")
                .raw(&payload[..len])]
        }
        // Battery level, 0-100 %.
        3 => {
            if len < 6 {
                return Vec::new();
            }
            vec![make("Archos-TBH")
                .device(format!("{id:08X}"))
                .extra("battery_ok", format!("{:.2}", f64::from(payload[5]) * 0.01))
                .extra("mic", "CRC")
                .raw(&payload[..len])]
        }
        // Battery low.
        4 => vec![make("Archos-TBH")
            .device(format!("{id:08X}"))
            .extra("battery_ok", "0")
            .extra("mic", "CRC")
            .raw(&payload[..len])],
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// emax.c — Emax W6 / Altronics / Optex / IMETEO weather station
// ---------------------------------------------------------------------------
pub fn emax(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 5] = [0xaa, 0xaa, 0xca, 0xca, 0x54];
    const MESSAGE_BITS: usize = 264;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let mut pos = 0usize;

    loop {
        let Some(found) = find_pattern_from(row, &PREAMBLE, 40, pos) else {
            return Vec::new();
        };
        if found + MESSAGE_BITS > row.bits {
            return Vec::new();
        }
        let after = found + 40;
        if after + 32 * 8 > row.bits {
            pos = after;
            continue;
        }
        let b = get_bytes(row, after, 32);

        let kind = (b[1] & 0xf0) >> 4;
        let subtype = b[3] & 0x03;

        let mut checksum = add_bytes(&b[..31]);
        if kind != 0 && subtype == 0x03 {
            checksum = checksum.wrapping_sub(0x9a);
        }
        if (checksum & 0xff) != u32::from(b[31]) {
            pos = after;
            continue;
        }

        let channel = b[1] & 0x0f;
        let id = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);
        let battery_low = b[3] & 0x08;
        let pairing = b[3] & 0x04;

        if kind != 0 {
            // External temperature/humidity sensor.
            let temp_raw =
                (i32::from(b[4] & 0x0f) << 8) | i32::from(b[5] & 0xf0) | i32::from(b[6] & 0x0f);
            let humidity = b[7];

            let (model, temp_c, is_fahrenheit) = match subtype {
                0x1 => (
                    "Altronics-X7064",
                    f_to_c((f64::from(temp_raw) - 900.0) * 0.1),
                    true,
                ),
                0x3 => (
                    "Altronics-X7064A",
                    (f64::from(temp_raw) - 500.0) * 0.1,
                    false,
                ),
                _ => {
                    pos = after + MESSAGE_BITS;
                    continue;
                }
            };

            let mut d = make(model)
                .device(format!("{id:03x}"))
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .extra("mic", "CHECKSUM")
                .raw(&b);
            if is_fahrenheit {
                d = d.extra("temperature_F", format!("{:.1}", (temp_c * 1.8) + 32.0));
            }
            if pairing != 0 {
                d = d.extra("pairing", "1");
            }
            return vec![d];
        }

        // Rain/wind station.
        let temp_raw = (i32::from(b[4] & 0x0f) << 8) | i32::from(b[5]);
        let temp_f = (f64::from(temp_raw) - 900.0) * 0.1;
        let humidity = b[6];
        let wind_raw = (u32::from(b[7].wrapping_sub(1)) << 8) | u32::from(b[8].wrapping_sub(1));
        let speed_kmh = f64::from(wind_raw) * 0.2;
        let direction =
            (u32::from(b[9].wrapping_sub(1) & 0x0f) << 8) | u32::from(b[10].wrapping_sub(1));
        let rain_raw = (u32::from(b[11].wrapping_sub(1)) << 8) | u32::from(b[12].wrapping_sub(1));
        let rain_mm = f64::from(rain_raw) * 0.2;

        let mut d = if b[29] == 0x17 {
            // With UV/Lux, without wind gust.
            let uv_index = b[13].wrapping_sub(1) & 0x1f;
            let lux_14 = b[14].wrapping_sub(1);
            let lux_15 = b[15].wrapping_sub(1);
            let lux_multi = (lux_14 & 0x80) >> 7;
            let mut light_lux = (u32::from(lux_14 & 0x7f) << 8) | u32::from(lux_15);
            if lux_multi == 1 {
                light_lux *= 10;
            }
            let tag = (b[13].wrapping_sub(1) & 0xc0) >> 6;
            let model = if tag != 3 { "Emax-W6" } else { "IMETEO-X6" };

            let mut d = make(model)
                .device(format!("{id:03x}"))
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, f_to_c(temp_f))
                .extra("temperature_F", format!("{temp_f:.1}"))
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
                .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
                .reading(IsmQuantity::WindDirDeg, f64::from(direction))
                .reading(IsmQuantity::RainMm, rain_mm)
                .extra("mic", "CHECKSUM")
                .raw(&b);
            if tag != 3 {
                d = d
                    .reading(IsmQuantity::UvIndex, f64::from(uv_index))
                    .reading(IsmQuantity::LuxLx, f64::from(light_lux));
            }
            d
        } else if b[29] == 0x16 && b[14] == 0x01 && b[15] == 0x01 {
            // Without UV/Lux, with wind gust.
            let gust_kmh = f64::from(b[16]) / 1.5;
            make("Emax-EM3551H")
                .device(format!("{id:03x}"))
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, f_to_c(temp_f))
                .extra("temperature_F", format!("{temp_f:.1}"))
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
                .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
                .reading(IsmQuantity::WindGustMs, gust_kmh / 3.6)
                .extra("wind_max_km_h", format!("{gust_kmh:.1}"))
                .reading(IsmQuantity::WindDirDeg, f64::from(direction))
                .reading(IsmQuantity::RainMm, rain_mm)
                .extra("mic", "CHECKSUM")
                .raw(&b)
        } else if b[29] == 0x16 {
            // With UV/Lux and wind gust (LaCrosse WS6262).
            let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;
            let gust_kmh = f64::from(b[16]) / 1.5;
            let uv_index = b[13].wrapping_sub(1) & 0x1f;
            let lux_14 = b[14].wrapping_sub(1);
            let lux_15 = b[15].wrapping_sub(1);
            let lux_multi = (lux_14 & 0x80) >> 7;
            let mut light_lux = (u32::from(lux_14 & 0x7f) << 8) | u32::from(lux_15);
            if lux_multi == 1 {
                light_lux *= 10;
            }
            make("Lacrosse-WS6262")
                .device(format!("{id:03x}"))
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
                .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
                .reading(IsmQuantity::WindGustMs, gust_kmh / 3.6)
                .extra("wind_max_km_h", format!("{gust_kmh:.1}"))
                .reading(IsmQuantity::WindDirDeg, f64::from(direction))
                .reading(IsmQuantity::RainMm, rain_mm)
                .reading(IsmQuantity::UvIndex, f64::from(uv_index))
                .reading(IsmQuantity::LuxLx, f64::from(light_lux))
                .extra("mic", "CHECKSUM")
                .raw(&b)
        } else {
            pos = after + MESSAGE_BITS;
            continue;
        };

        if pairing != 0 {
            d = d.extra("pairing", "1");
        }
        return vec![d];
    }
}

// ---------------------------------------------------------------------------
// inkbird_ith20r.c — Inkbird ITH-20R / IBS-P01R
// ---------------------------------------------------------------------------
pub fn inkbird_ith20r(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 5] = [0xaa, 0xaa, 0xaa, 0x2d, 0xd4];
    const MSG_BYTES: usize = 19;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 187 {
        return Vec::new();
    }

    let Some(start) = row.find_pattern(&PREAMBLE, 40) else {
        return Vec::new();
    };
    let start = start + 40;
    let len = row.bits - start;
    if len.div_ceil(8) < MSG_BYTES {
        return Vec::new();
    }

    let msg = get_bytes(row, start, MSG_BYTES);

    // CRC-16, reflected poly 0x8005 with the reflected init 0x2f61.
    let crc_calc = crc16lsb(&msg[..16], 0xa001, 0x86f4);
    let crc_recv = (u16::from(msg[17]) << 8) | u16::from(msg[16]);
    if crc_recv != crc_calc {
        return Vec::new();
    }

    let sensor_num = msg[4];
    let battery_ok = f64::from(msg[7]) * 0.01;
    let sensor_id = (u16::from(msg[9]) << 8) | u16::from(msg[8]);
    let temperature = f64::from(i16::from_le_bytes([msg[10], msg[11]])) * 0.1;
    let temperature_ext = f64::from(i16::from_le_bytes([msg[12], msg[13]])) * 0.1;
    let humidity = f64::from((u16::from(msg[15]) << 8) | u16::from(msg[14])) * 0.1;

    vec![make("Inkbird-ITH20R")
        .device(sensor_id.to_string())
        .extra("battery_ok", format!("{battery_ok:.2}"))
        .extra("sensor_num", sensor_num.to_string())
        .reading(IsmQuantity::TempC, temperature)
        .extra("temperature_2_C", format!("{temperature_ext:.1}"))
        .reading(IsmQuantity::HumidityPct, humidity)
        .extra("mic", "CRC")
        .raw(&msg)]
}

// ---------------------------------------------------------------------------
// lacrosse_breezepro.c — LaCrosse LTV-WSDTH01 Breeze Pro wind sensor
// ---------------------------------------------------------------------------
pub fn lacrosse_breezepro(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xd2, 0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 264 {
        return Vec::new();
    }

    let Some(mut offset) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    offset += 32;
    let b = get_bytes(row, offset, 11);

    if crc8(0x31, 0x00, &b) != 0 {
        return Vec::new();
    }

    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let flags = b[3] & 0xf1;
    let seq = (b[3] & 0x0e) >> 1;
    let raw_temp = (u16::from(b[4]) << 4) | u16::from(b[5] >> 4);
    let humidity = (u16::from(b[5] & 0x0f) << 8) | u16::from(b[6]);
    let raw_speed = (u16::from(b[7]) << 4) | u16::from(b[8] >> 4);
    let direction = (u16::from(b[8] & 0x0f) << 8) | u16::from(b[9]);

    let temp_c = (f64::from(raw_temp) - 400.0) * 0.1;
    let speed_kmh = f64::from(raw_speed) * 0.1;

    if humidity > 100
        || !(-40.0..=70.0).contains(&temp_c)
        || direction > 360
        || !(0.0..=200.0).contains(&speed_kmh)
    {
        return Vec::new();
    }

    vec![make("LaCrosse-BreezePro")
        .device(format!("{id:06x}"))
        .extra("seq", format!("{seq:01x}"))
        .extra("flags", flags.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
        .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
        .reading(IsmQuantity::WindDirDeg, f64::from(direction))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// lacrosse_r1.c — LaCrosse LTV-R1/R3 rainfall gauge, LTV-W1/W2 wind sensor
// ---------------------------------------------------------------------------
pub fn lacrosse_r1(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xd2, 0xaa, 0x2d, 0xd4];

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let msg_len = row.bits;
    if !(170..=272).contains(&msg_len) {
        return Vec::new();
    }

    let Some(mut offset) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    offset += 32;
    let b = get_bytes(row, offset, 20);

    let mut rev = 1u8;
    let chk = crc8(0x31, 0x00, &b[..11]);
    if chk == 0
        && b[4] == 0xaa
        && b[5] == 0xaa
        && b[6] == 0xaa
        && (b[8] & 0x0f) == 0x0a
        && b[9] == 0xaa
    {
        rev = 9; // LTV-W1/W2
    } else if chk == 0 && b[10] != 0 {
        rev = 3; // LTV-R3 and TFA 30.3802.02
    } else {
        let chk = crc8(0x31, 0x00, &b[..8]);
        if b[10] != 0 || chk != 0 {
            return Vec::new();
        }
    }

    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let flags = b[3] & 0x31;
    let batt_low = (b[3] & 0x80) >> 7;
    let startup = (b[3] & 0x40) >> 6;
    let seq = (b[3] & 0x0e) >> 1;
    let raw_rain1 = (u32::from(b[5] ^ 0xaa) << 16) | (u32::from(b[4]) << 8) | u32::from(b[6]);
    let raw_rain2 = (u32::from(b[8] ^ 0xaa) << 16) | (u32::from(b[7]) << 8) | u32::from(b[9]);
    let raw_wind = (u16::from(b[7]) << 4) | u16::from(b[8] >> 4);

    let rain_mm = f64::from(raw_rain1) * 0.25;
    let rain2_mm = f64::from(raw_rain2) * 0.25;
    let wspeed_kmh = f64::from(raw_wind) * 0.1;

    let model = match rev {
        3 => "LaCrosse-R3",
        9 => "LaCrosse-W1",
        _ => "LaCrosse-R1",
    };

    let mut d = make(model)
        .device(format!("{id:06x}"))
        .extra("battery_ok", bool_int(batt_low == 0))
        .extra("seq", seq.to_string())
        .extra("mic", "CRC")
        .raw(&b);
    if startup != 0 {
        d = d.extra("startup", startup.to_string());
    }
    if flags != 0 {
        d = d.extra("flags", flags.to_string());
    }
    if rev != 9 {
        d = d.reading(IsmQuantity::RainMm, rain_mm);
    }
    if rev == 3 {
        d = d.extra("rain2_mm", format!("{rain2_mm:.2}"));
    }
    if rev == 9 {
        d = d
            .reading(IsmQuantity::WindAvgMs, wspeed_kmh / 3.6)
            .extra("wind_avg_km_h", format!("{wspeed_kmh:.1}"));
    }

    vec![d]
}

// ---------------------------------------------------------------------------
// lacrosse_th3.c — LaCrosse LTV-TH3 / LTV-TH2 / LTV-TH2i
// ---------------------------------------------------------------------------
pub fn lacrosse_th3(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xd2, 0xaa, 0x2d, 0xd4];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if !(156..=290).contains(&row.bits) {
        return Vec::new();
    }
    let model_num = if row.bits < 280 { 3 } else { 2 };

    let Some(mut offset) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    offset += 32;
    let b = get_bytes(row, offset, 8);

    let chk3 = crc8(0x31, 0x00, &b);
    let chk2 = crc8(0x31, 0xac, &b);
    let chk2i = crc8(0x31, 0xb2, &b);
    if chk3 != 0 && chk2 != 0 && chk2i != 0 {
        return Vec::new();
    }

    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let flags = b[3] & 0x31;
    let batt_low = (b[3] & 0x80) >> 7;
    let retrans = (b[3] & 0x40) >> 6;
    let seq = (b[3] & 0x0e) >> 1;
    let raw_temp = (u16::from(b[4]) << 4) | u16::from(b[5] >> 4);
    let humidity = (u16::from(b[5] & 0x0f) << 8) | u16::from(b[6]);
    let temp_c = (f64::from(raw_temp) - 400.0) * 0.1;

    if humidity > 100 || !(-50.0..=70.0).contains(&temp_c) {
        return Vec::new();
    }

    let model = if model_num == 3 {
        "LaCrosse-TH3"
    } else {
        "LaCrosse-TH2"
    };

    let mut d = make(model)
        .device(format!("{id:06x}"))
        .extra("battery_ok", bool_int(batt_low == 0))
        .extra("seq", seq.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b);
    if retrans != 0 {
        d = d.extra("retransmit", retrans.to_string());
    }
    if flags != 0 {
        d = d.extra("flags", flags.to_string());
    }

    vec![d]
}

// ---------------------------------------------------------------------------
// netatmo_thw.c — NetAtmo outdoor temp/hum and wind sensors
// ---------------------------------------------------------------------------
pub fn netatmo_thw(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0xe7, 0x12];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(start) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };

    let len_byte = get_byte(row, start + 32);
    let len = usize::from(len_byte);
    if start + 32 + (len + 2) * 8 > row.bits {
        return Vec::new();
    }

    let mut frame = vec![0u8; len + 3];
    frame[0] = len_byte;
    let body = get_bytes(row, start + 40, len + 2);
    frame[1..].copy_from_slice(&body);

    let crc = crc16(0x8005, 0xffff, &frame[..len + 1]);
    let received = (u16::from(frame[len + 1]) << 8) | u16::from(frame[len + 2]);
    if received != crc {
        return Vec::new();
    }

    // The short status message is the smallest layout; anything shorter is
    // truncated before even the fixed header is present.
    if len < 4 {
        return Vec::new();
    }

    let b = &frame[..];
    let id = (u32::from(b[1]) << 24)
        | (u32::from(b[2]) << 16)
        | (u32::from(b[3]) << 8)
        | u32::from(b[4]);
    let signal = b[6] as i8;

    if len == 6 {
        return vec![make("NetAtmo-TH")
            .device(format!("{id:08x}"))
            .extra("signal_dB", signal.to_string())
            .extra("mic", "CRC")
            .raw(b)];
    }

    if len == 0x19 {
        let battery_mv = (i32::from(b[8]) * 256 + i32::from(b[7])) * 2;
        let temp_raw = i16::from_le_bytes([b[22], b[23]]);
        let temp_c = f64::from(temp_raw) * 0.1;
        let humidity = b[25];

        return vec![make("NetAtmo-TH")
            .device(format!("{id:08x}"))
            .extra("battery_mV", battery_mv.to_string())
            .extra("signal_dB", signal.to_string())
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .extra("mic", "CRC")
            .raw(b)];
    }

    if len == 0x31 {
        let battery_mv = i32::from(b[8]) * 256 + i32::from(b[7]);
        let raw_a_315 = i32::from(i16::from_le_bytes([b[25], b[26]]));
        let raw_b_315 = i32::from(i16::from_le_bytes([b[27], b[28]]));
        let raw_c_045 = i32::from(i16::from_le_bytes([b[29], b[30]]));
        let raw_d_045 = i32::from(i16::from_le_bytes([b[31], b[32]]));
        let ws315 = raw_a_315 + raw_b_315;
        let ws45 = raw_c_045 + raw_d_045;
        let wind_speed = f64::from(ws45 * ws45 + ws315 * ws315).sqrt() * 0.05;
        let angle = (ws45 as f64).atan2(ws315 as f64) / std::f64::consts::PI * 180.0 + 315.0;
        let wind_dir = angle as i32 % 360;

        return vec![make("NetAtmo-Wind")
            .device(format!("{id:08x}"))
            .extra("battery_mV", battery_mv.to_string())
            .extra("signal_dB", signal.to_string())
            .extra("raw_a_315", raw_a_315.to_string())
            .extra("raw_b_315", raw_b_315.to_string())
            .extra("raw_c_045", raw_c_045.to_string())
            .extra("raw_d_045", raw_d_045.to_string())
            .reading(IsmQuantity::WindAvgMs, wind_speed / 3.6)
            .extra("wind_spd_km_h", format!("{wind_speed:.1}"))
            .reading(IsmQuantity::WindDirDeg, f64::from(wind_dir))
            .extra("mic", "CRC")
            .raw(b)];
    }

    vec![make("NetAtmo-THW")
        .device(format!("{id:08x}"))
        .extra("signal_dB", signal.to_string())
        .extra("mic", "CRC")
        .raw(b)]
}

// ---------------------------------------------------------------------------
// tfa_30_390x.c — TFA Dostmann 30.390X ID-AX series
// ---------------------------------------------------------------------------
pub fn tfa_30_390x(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 4] = [0x4b, 0x2d, 0xd4, 0x2b];
    const SYNC_BITS: usize = 32;

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let Some(bitpos) = row.find_pattern(&SYNC, SYNC_BITS) else {
        return Vec::new();
    };
    if bitpos + SYNC_BITS + 8 > row.bits {
        return Vec::new();
    }

    let len = usize::from(get_byte(row, bitpos + SYNC_BITS));
    if len != 24 && len != 30 && len != 36 {
        return Vec::new();
    }
    if bitpos + SYNC_BITS + len * 8 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, bitpos, SYNC_BITS / 8 + len);

    let crc_calc = crc32_le(&b[4..len]);
    let crc_frame = u32::from_le_bytes([b[len], b[len + 1], b[len + 2], b[len + 3]]);
    if crc_calc != crc_frame {
        return Vec::new();
    }

    if b[5] == 0 && b[6] == 0 && b[7] == 0 && b[8] == 0 {
        return Vec::new();
    }

    let id_str = format!("{:02X}{:02X}{:02X}{:02X}", b[5], b[6], b[7], b[8]);
    let battery_ok = b[9] & 0x08 == 0;
    let manual_transmit = (b[9] & 0x02) >> 1;
    let seq_number = u16::from(b[10]) | (u16::from(b[11]) << 8);

    let (model, temp_c, ext_c, humidity) = match b[5] {
        // ID-A0 and ID-A6 share a layout, only the model name differs.
        0xa0 | 0xa6 => {
            if len != 30 {
                return Vec::new();
            }
            let mut temp = [0.0f64; 3];
            let mut hum = [0.0f64; 3];
            for k in 0..3 {
                let raw = u16::from(b[12 + k * 6]) | (u16::from(b[13 + k * 6]) << 8);
                temp[k] = sign_extend(u64::from(raw), 11) as f64 * 0.1;
                hum[k] =
                    f64::from(u16::from(b[14 + k * 6]) | (u16::from(b[15 + k * 6]) << 8)) * 0.1;
            }
            let model = if b[5] == 0xa0 {
                "TFA-303908"
            } else {
                "TFA-303906"
            };
            (model, Some(temp), None, Some(hum))
        }
        // ID-A3: internal + external temperature.
        0xa3 => {
            if len != 30 {
                return Vec::new();
            }
            let mut temp = [0.0f64; 3];
            let mut ext = [0.0f64; 3];
            for k in 0..3 {
                let raw = u16::from(b[12 + k * 6]) | (u16::from(b[13 + k * 6]) << 8);
                temp[k] = sign_extend(u64::from(raw), 11) as f64 * 0.1;
                let raw_ext = u16::from(b[14 + k * 6]) | (u16::from(b[15 + k * 6]) << 8);
                ext[k] = sign_extend(u64::from(raw_ext), 11) as f64 * 0.1;
            }
            ("TFA-303902", Some(temp), Some(ext), None)
        }
        // ID-A4: internal + external temperature and humidity.
        0xa4 => {
            if len != 36 {
                return Vec::new();
            }
            let mut temp = [0.0f64; 3];
            let mut ext = [0.0f64; 3];
            let mut hum = [0.0f64; 3];
            for k in 0..3 {
                let raw = u16::from(b[12 + k * 8]) | (u16::from(b[13 + k * 8]) << 8);
                temp[k] = sign_extend(u64::from(raw), 12) as f64 * 0.1;
                hum[k] =
                    f64::from(u16::from(b[14 + k * 8]) | (u16::from(b[15 + k * 8]) << 8)) * 0.1;
                let raw_ext = u16::from(b[16 + k * 8]) | (u16::from(b[17 + k * 8]) << 8);
                ext[k] = sign_extend(u64::from(raw_ext), 12) as f64 * 0.1;
            }
            ("TFA-303905", Some(temp), Some(ext), Some(hum))
        }
        // ID-A5: internal temperature only.
        0xa5 => {
            if len != 24 {
                return Vec::new();
            }
            let mut temp = [0.0f64; 3];
            for k in 0..3 {
                let raw = u16::from(b[12 + k * 4]) | (u16::from(b[13 + k * 4]) << 8);
                temp[k] = sign_extend(u64::from(raw), 11) as f64 * 0.1;
            }
            ("TFA-303901", Some(temp), None, None)
        }
        _ => return Vec::new(),
    };

    let mut d = make(model)
        .device(id_str)
        .extra("battery_ok", bool_int(battery_ok))
        .extra("manual_transmit", manual_transmit.to_string())
        .extra("seq_number", seq_number.to_string())
        .extra("mic", "CRC")
        .raw(&b);

    if let Some(temp) = temp_c {
        d = d
            .reading(IsmQuantity::TempC, temp[0])
            .extra("temperature_C_last", fmt_list(&temp, 1));
    }
    if let Some(hum) = humidity {
        d = d
            .reading(IsmQuantity::HumidityPct, hum[0])
            .extra("humidity_last", fmt_list(&hum, 1));
    }
    if let Some(ext) = ext_c {
        d = d
            .extra("temperature_C_ext", format!("{:.1}", ext[0]))
            .extra("temperature_C_ext_last", fmt_list(&ext, 1));
    }

    vec![d]
}

// ---------------------------------------------------------------------------
// thermopro_tp211b.c — ThermoPro TP211B thermometer
// ---------------------------------------------------------------------------
fn tp211b_checksum(b: &[u8]) -> u16 {
    const XOR_TABLE: [u16; 48] = [
        0xc881, 0xc441, 0xc221, 0xc111, 0xc089, 0xc045, 0xc023, 0xc010, 0xc01f, 0xc00e, 0x6007,
        0x9002, 0x4801, 0x8401, 0xe201, 0xd101, 0xde01, 0xcf01, 0xc781, 0xc3c1, 0xc1e1, 0xc0f1,
        0xc079, 0xc03d, 0xc029, 0xc015, 0xc00b, 0xc004, 0x6002, 0x3001, 0xb801, 0xfc01, 0xe801,
        0xd401, 0xca01, 0xc501, 0xc281, 0xc141, 0xc0a1, 0xc051, 0xc061, 0xc031, 0xc019, 0xc00d,
        0xc007, 0xc002, 0x6001, 0x9001,
    ];

    let mut checksum = 0x411bu16;
    for n in 0..6 {
        for i in 0..8 {
            let bit = (u32::from(b[n]) << (i + 1)) & 0x100;
            if bit != 0 {
                checksum ^= XOR_TABLE[n * 8 + i];
            }
        }
    }
    checksum
}

pub fn thermopro_tp211b(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0x55, 0x2d, 0xd4];

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let msg_len = row.bits;

    let Some(mut offset) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    if msg_len - offset < 64 {
        return Vec::new();
    }
    offset += 24;
    let b = get_bytes(row, offset, 8);

    if b[5] != 0xaa {
        return Vec::new();
    }
    if b[..5].iter().all(|v| *v == 0x00) || b[..5].iter().all(|v| *v == 0xff) {
        return Vec::new();
    }

    let checksum_calc = tp211b_checksum(&b);
    let checksum_row = (u16::from(b[6]) << 8) | u16::from(b[7]);
    if checksum_row != checksum_calc {
        return Vec::new();
    }

    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let temp_raw = (u16::from(b[3] & 0x0f) << 8) | u16::from(b[4]);
    let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;
    let low_bat = (b[3] & 0x80) >> 7;

    vec![make("ThermoPro-TP211B")
        .device(format!("{id:06x}"))
        .extra("battery_ok", bool_int(low_bat == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// vevor_7in1.c — Vevor 7-in-1 weather station (YT60231/YT60234)
// ---------------------------------------------------------------------------
pub fn vevor_7in1(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 5] = [0xaa, 0xaa, 0xca, 0xca, 0x54];
    const MESSAGE_BITS: usize = 264;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let mut pos = 0usize;

    loop {
        let Some(found) = find_pattern_from(row, &PREAMBLE, 40, pos) else {
            return Vec::new();
        };
        if found + MESSAGE_BITS > row.bits {
            return Vec::new();
        }
        let after = found + 40;
        if after + 21 * 8 > row.bits {
            pos = after;
            continue;
        }
        let mut b = get_bytes(row, after, 21);

        if (add_bytes(&b[..19]) & 0xff) != u32::from(b[19]) {
            pos = after;
            continue;
        }
        if b[20] != b[18].wrapping_add(1) {
            pos = after;
            continue;
        }

        // Multi-byte values carry a per-byte offset of one.
        b[8] = b[8].wrapping_sub(1);
        b[9] = b[9].wrapping_sub(1);
        b[11] = b[11].wrapping_sub(1);
        b[12] = b[12].wrapping_sub(1);
        b[13] = b[13].wrapping_sub(1);
        b[14] = b[14].wrapping_sub(1);
        b[16] = b[16].wrapping_sub(1);
        b[17] = b[17].wrapping_sub(1);

        let channel = b[1] & 0x0f;
        let id = (u16::from(b[2]) << 8) | u16::from(b[3]);
        let battery_low = (b[4] & 0x80) >> 7;

        if b[0] == 0xaa && b[1] == 0 {
            let temp_raw = (i32::from(b[5]) << 8) | i32::from(b[6]);
            let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;
            let humidity = b[7];
            let wind_raw = (u32::from(b[8]) << 8) | u32::from(b[9]);
            let speed_kmh = f64::from(wind_raw) / 8.333;
            let gust_kmh = f64::from(b[10]) / 1.25;
            let direction = (u16::from(b[11] & 0x0f) << 8) | u16::from(b[12]);
            let rain_raw = (u32::from(b[13]) << 8) | u32::from(b[14]);
            let rain_mm = f64::from(rain_raw) * 0.233;
            let uv_index = i32::from(b[15] & 0x1f) - 1;
            let mut light_lux = (u32::from(b[16]) << 8) | u32::from(b[17]);
            let lux_multi = (light_lux & 0x8000) >> 15;
            if lux_multi == 1 {
                light_lux = (light_lux & 0x7fff) * 10;
            }

            return vec![make("Vevor-7in1")
                .device(format!("{id:04x}"))
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
                .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
                .reading(IsmQuantity::WindGustMs, gust_kmh / 3.6)
                .extra("wind_max_km_h", format!("{gust_kmh:.1}"))
                .reading(IsmQuantity::WindDirDeg, f64::from(direction))
                .reading(IsmQuantity::RainMm, rain_mm)
                .reading(IsmQuantity::UvIndex, f64::from(uv_index))
                .reading(IsmQuantity::LuxLx, f64::from(light_lux))
                .extra("mic", "CHECKSUM")
                .raw(&b)];
        }

        pos = after + MESSAGE_BITS;
    }
}

// ---------------------------------------------------------------------------
// ecowitt.c — Ecowitt WH53/WH0280/WH0281A outdoor thermometer
// ---------------------------------------------------------------------------
pub fn ecowitt(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 2] = [0xf5, 0x30];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let Some(pos) = row.find_pattern(&PREAMBLE, 12) else {
        return Vec::new();
    };
    if row.bits - pos < 52 {
        return Vec::new();
    }

    // Skip the first four bits so the 0x53 model code stays at b[0].
    let b = get_bytes(row, pos + 4, 6);

    if crc8(0x31, 0x00, &b) != 0 {
        return Vec::new();
    }

    let sensor_id = b[1];
    let channel = (b[2] >> 4) + 1;
    if channel > 3 {
        return Vec::new();
    }
    if b[2] & (4 | 8) != 0 {
        return Vec::new();
    }

    let temp_raw = (u16::from(b[2] & 0x03) << 8) | u16::from(b[3]);
    let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;

    if b[4] != 0xff {
        return Vec::new();
    }

    vec![make("Ecowitt-WH53")
        .device(sensor_id.to_string())
        .extra("channel", channel.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// cavius.c — Cavius smoke/heat/water detector and door/window sensor
// ---------------------------------------------------------------------------
pub fn cavius(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0x43, 0x61, 0x76, 0x69];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let Some(bit_offset) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    if bit_offset + 22 * 8 >= row.bits {
        return Vec::new();
    }
    let bit_offset = bit_offset + 32;

    let mut databits = manchester_decode(row, bit_offset, 11 * 8);
    databits.invert();

    if databits.bits < 11 * 8 {
        return Vec::new();
    }
    let b = row_bytes(&databits, 11);

    if crc8le(&b[..7], 0x31, 0x00) != 0 {
        return Vec::new();
    }

    let net_id = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);
    let sender_id = (u32::from(b[7]) << 24)
        | (u32::from(b[8]) << 16)
        | (u32::from(b[9]) << 8)
        | u32::from(b[10]);
    let batt_low = b[4] & 0x08 != 0;
    let message = b[4] & 0xf7;

    let mut text = if batt_low { "Battery low" } else { "Unknown" };
    text = match message {
        0x20 => "Fire alarm",
        0x04 => "Alarm muted",
        0x80 => "Pairing",
        0x40 => "Test alarm",
        0x10 => "Warning/Water detected",
        _ => text,
    };

    vec![make("Cavius-Security")
        .device(sender_id.to_string())
        .extra("battery_ok", bool_int(!batt_low))
        .extra("net_id", net_id.to_string())
        .extra("message", message.to_string())
        .extra("text", text)
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn cavius_door(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xaa, 0xaa, 0xd3, 0x15, 0x27];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let row_len = row.bits;

    let Some(bit_offset) = row.find_pattern(&PREAMBLE, 48) else {
        return Vec::new();
    };
    let bit_offset = bit_offset + 48;

    if bit_offset + 9 * 8 > row_len {
        return Vec::new();
    }

    let b = get_bytes(row, bit_offset, 9);

    if crc8(0x07, 0x00, &b[..8]) != b[8] {
        return Vec::new();
    }

    let state = match b[7] {
        0x25 => "open",
        0x24 => "closed",
        _ => return Vec::new(),
    };

    let id = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[1], b[2], b[3], b[4], b[5], b[6]
    );

    vec![make("Cavius-Door")
        .device(id)
        .extra("state", state)
        .extra("counter", b[0].to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // ambientweather_wh31e.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 14.0,
                ..OokSpec::pcm(56.0, 1800.0, 1500.0)
            },
            ambientweather_wh31e,
        ),
        // archos_tbh.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 53.0,
                ..OokSpec::pcm(212.0, 0.0, 3000.0)
            },
            archos_tbh,
        ),
        // emax.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 22.5,
                ..OokSpec::pcm(90.0, 0.0, 9000.0)
            },
            emax,
        ),
        // inkbird_ith20r.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 25.0,
                ..OokSpec::pcm(100.0, 0.0, 4000.0)
            },
            inkbird_ith20r,
        ),
        // lacrosse_breezepro.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 26.75,
                ..OokSpec::pcm(107.0, 0.0, 5900.0)
            },
            lacrosse_breezepro,
        ),
        // lacrosse_r1.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 26.0,
                ..OokSpec::pcm(104.0, 0.0, 9600.0)
            },
            lacrosse_r1,
        ),
        // lacrosse_th3.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 26.0,
                ..OokSpec::pcm(104.0, 0.0, 9600.0)
            },
            lacrosse_th3,
        ),
        // netatmo_thw.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 2.125,
                ..OokSpec::pcm(8.5, 0.0, 800.0)
            },
            netatmo_thw,
        ),
        // tfa_30_390x.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 5.0,
                ..OokSpec::pcm(61.0, 0.0, 3500.0)
            },
            tfa_30_390x,
        ),
        // thermopro_tp211b.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 26.25,
                ..OokSpec::pcm(105.0, 0.0, 1500.0)
            },
            thermopro_tp211b,
        ),
        // vevor_7in1.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 21.75,
                ..OokSpec::pcm(87.0, 0.0, 9000.0)
            },
            vevor_7in1,
        ),
        // ecowitt.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 370.0,
                ..OokSpec::pwm(500.0, 1480.0, 1500.0, 2000.0)
            },
            ecowitt,
        ),
        // cavius.c: FSK_PULSE_PCM (alarms)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 51.5,
                sync_us: 2700.0,
                ..OokSpec::pcm(206.0, 1000.0, 1000.0)
            },
            cavius,
        ),
        // cavius.c: FSK_PULSE_PCM (door/window sensor)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 103.75,
                ..OokSpec::pcm(415.0, 0.0, 3000.0)
            },
            cavius_door,
        ),
    ]
}
