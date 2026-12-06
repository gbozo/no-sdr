//! Batch 12: PCM/Manchester sensors ported directly from upstream.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// rainpoint.c — RainPoint soil temperature/moisture
// ---------------------------------------------------------------------------
pub fn rainpoint(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if !(232..=3000).contains(&row.bits) {
        return Vec::new();
    }
    let Some(pos) = row.find_pattern(&[0xAA, 0xA9], 16) else {
        return Vec::new();
    };
    let start = pos + 16 - 2;
    let mut decoded = manchester_decode(row, start, 96);
    if decoded.bits < 96 {
        return Vec::new();
    }
    decoded.invert();
    let mut b = row_bytes(&decoded, 12);
    reflect_bytes(&mut b);
    if (add_nibbles(&b[..10]) & 0xFF) != u32::from(b[10]) {
        return Vec::new();
    }
    let sync = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let id = (u16::from(b[2]) << 8) | u16::from(b[3]);
    let flags = b[4];
    let status = (u16::from(b[5]) << 8) | u16::from(b[6]);
    let temp = f64::from(b[7] as i8);
    let moisture = b[8];
    let channel = match flags {
        0x9F => 1,
        0xB1 => 2,
        0xB7 => 3,
        _ => 0,
    };
    vec![make("RainPoint-Soil")
        .device(format!("{id:04x}"))
        .extra("channel", channel.to_string())
        .extra("sync", format!("{sync:04x}"))
        .extra("flags", format!("{flags:02x}"))
        .extra("status", format!("{status:04x}"))
        .reading(IsmQuantity::TempC, temp)
        .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// rainpoint_hcs012arf.c — RainPoint HCS012ARF rain gauge
// ---------------------------------------------------------------------------
pub fn rainpoint_hcs012arf(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 4, 163) else {
        return Vec::new();
    };
    if row.bits > 163 {
        return Vec::new();
    }
    let mut decoded = manchester_decode(row, 0, 80);
    if decoded.bits < 80 {
        return Vec::new();
    }
    decoded.invert();
    let mut b = row_bytes(&decoded, 10);
    reflect_bytes(&mut b);
    if b[0] != 0xA5 {
        return Vec::new();
    }
    if (add_bytes(&b[1..9]) & 0xFF) != u32::from(b[9]) {
        return Vec::new();
    }
    let id = (u32::from(b[4]) << 24)
        | (u32::from(b[3]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[1]);
    let flags1 = b[5];
    let bat_low = (flags1 & 0x02) >> 1;
    let flags2 = b[6];
    let rain_raw = (u16::from(b[8]) << 8) | u16::from(b[7]);
    let rain_mm = f64::from(rain_raw) * 1.179;
    vec![make("RainPoint-HCS012ARF")
        .device(id.to_string())
        .extra("flags1", ((flags1 >> 2) as u8).to_string())
        .extra("flags2", flags2.to_string())
        .extra("battery", if bat_low == 0 { "ok" } else { "low" })
        .reading(IsmQuantity::RainMm, rain_mm)
        .extra("rain_counter", rain_raw.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// power_smart.c — Power Smart blind remotes
// ---------------------------------------------------------------------------
pub fn power_smart(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        let mut pos = 0usize;
        while let Some(found) = row.find_pattern(&[0xAA, 0xA6], 16) {
            let start = pos + found;
            if start + 128 > row.bits {
                break;
            }
            let mut mc = manchester_decode(row, start, 64);
            if mc.bits < 64 {
                pos = start + 2;
                continue;
            }
            mc.invert();
            let b = row_bytes(&mc, 8);
            if b[0] != 0xFD || b[4] != 0xAA {
                pos = start + 2;
                continue;
            }
            if b[1] ^ b[5] != 0xFF
                || b[2] ^ b[6] != 0xFF
                || b[3] != (!b[7]).wrapping_sub(1)
            {
                pos = start + 2;
                continue;
            }
            let button = ((b[1] >> 6) & 0x2) | (b[2] & 0x1);
            let channel = (b[1] >> 1) & 0x3F;
            let id = ((((u32::from(b[1] & 0x7F)) << 7) | u32::from(b[2] >> 1)) << 8) | u32::from(b[3]);
            let control = match button {
                1 => "Down",
                2 => "Up",
                3 => "Stop",
                _ => "Unknown",
            };
            return vec![make("PowerSmart-Remote")
                .device(format!("{id:06x}"))
                .extra("channel", channel.to_string())
                .extra("button", button.to_string())
                .extra("control", control)
                .extra("mic", "CHECKSUM")
                .raw(&b)];
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// proflame2.c — SmartFire Proflame 2 remote
// ---------------------------------------------------------------------------
pub fn proflame2(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        let mut out = [0u8; 7];
        let mut pos = 0usize;
        let mut complete = true;
        for (f, slot) in out.iter_mut().enumerate() {
            if row.bits.saturating_sub(pos) < 26 {
                complete = false;
                break;
            }
            let sync = get_bits(row, pos, 4) as u8;
            pos += 4;
            if sync != 0xE {
                complete = false;
                break;
            }
            let decoded = manchester_decode(row, pos, 11);
            if decoded.bits != 11 {
                complete = false;
                break;
            }
            pos += 22;
            let data = get_byte(&decoded, 0) ^ 0xFF;
            let flag = get_byte(&decoded, 8) ^ 0xE0;
            let pad = (flag >> 7) & 1;
            let par = (flag >> 6) & 1;
            let end = (flag >> 5) & 1;
            if pad != u8::from(f == 0) || parity8(data) ^ pad ^ par != 0 || end != 1 {
                complete = false;
                break;
            }
            *slot = data;
        }
        if !complete {
            continue;
        }
        let id = (u32::from(out[0]) << 16) | (u32::from(out[1]) << 8) | u32::from(out[2]);
        let cmd1 = out[3];
        let cmd2 = out[4];
        let err1 = out[5];
        let err2 = out[6];
        let pilot = cmd1 >> 7;
        let light = (cmd1 & 0x70) >> 4;
        let thermostat = (cmd1 & 0x02) >> 1;
        let power = cmd1 & 0x01;
        let front = cmd2 >> 7;
        let fan = (cmd2 & 0x70) >> 4;
        let aux = (cmd2 & 0x08) >> 3;
        let flame = cmd2 & 0x07;
        return vec![make("Proflame2-Remote")
            .device(format!("{id:06x}"))
            .extra("cmd1", format!("{cmd1:02x}"))
            .extra("cmd2", format!("{cmd2:02x}"))
            .extra("err1", format!("{err1:02x}"))
            .extra("err2", format!("{err2:02x}"))
            .extra("pilot", pilot.to_string())
            .extra("light", light.to_string())
            .extra("thermostat", thermostat.to_string())
            .extra("power", power.to_string())
            .extra("front", front.to_string())
            .extra("fan", fan.to_string())
            .extra("aux", aux.to_string())
            .extra("flame", flame.to_string())
            .extra("mic", "CHECKSUM")
            .raw(&out)];
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// sainlogic_sa8.c — Sainlogic / Gevanti SA8 weather station (UART over PCM)
// ---------------------------------------------------------------------------
pub fn sainlogic_sa8(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let Some(pos) = row.find_pattern(&[0xFC, 0x95], 16) else {
        return Vec::new();
    };
    let start = pos + 16;
    if start >= row.bits {
        return Vec::new();
    }
    let num_bits = (row.bits - start).min(41 * 10);
    let mut b = [0u8; 41];
    if uart_8n1(row, start, num_bits, &mut b) < 41 {
        return Vec::new();
    }
    let id = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[4], b[3], b[6], b[5], b[8], b[7]
    );
    let counter = (u16::from(b[16]) << 8) | u16::from(b[15]);
    let temp_raw = ((u16::from(b[20]) << 8) | u16::from(b[19])) as i16;
    let temp = f64::from(temp_raw) * 0.1;
    let humidity = b[21];
    let gust = f64::from((u16::from(b[28]) << 8) | u16::from(b[27])) * 0.036;
    let wind = f64::from((u16::from(b[30]) << 8) | u16::from(b[29])) * 0.036;
    let direction = f64::from((u16::from(b[32]) << 8) | u16::from(b[31]));
    let rain = f64::from((u16::from(b[34]) << 8) | u16::from(b[33])) * 0.428_936_17;
    let unknown = (u16::from(b[36]) << 8) | u16::from(b[35]);
    let battery_ok = (b[38] & 0x10) >> 4;
    let flags = (u16::from(b[38]) << 8) | u16::from(b[37]);
    vec![make("Sainlogic-SA8")
        .device(id)
        .extra("battery", if battery_ok != 0 { "ok" } else { "low" })
        .extra("counter", counter.to_string())
        .reading(IsmQuantity::TempC, temp)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .reading(IsmQuantity::WindAvgMs, wind / 3.6)
        .reading(IsmQuantity::WindGustMs, gust / 3.6)
        .reading(IsmQuantity::WindDirDeg, direction)
        .reading(IsmQuantity::RainMm, rain)
        .extra("unknown", format!("{unknown:04x}"))
        .extra("flags", format!("{flags:04x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// neptune_r900.c — Neptune R900 flow meter (PCM, base-6)
// ---------------------------------------------------------------------------
const NEPTUNE_MAP16TO6: [i8; 16] = [-1, -1, -1, 0, -1, 1, 2, -1, -1, 5, 4, -1, 3, -1, -1, -1];

fn neptune_r900_common(bb: &BitBuffer, is_bcd: bool) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    const PREAMBLE: [u8; 7] = [0x55, 0x55, 0x55, 0xA9, 0x66, 0x69, 0x65];
    let Some(start) = row.find_pattern(&PREAMBLE, 56) else {
        return Vec::new();
    };
    if start + 56 + 168 > row.bits {
        return Vec::new();
    }
    let mut base6 = [0u8; 21];
    let mut count = 0usize;
    let mut k = start + 56;
    while k < start + 56 + 168 && count < base6.len() {
        let byte = get_byte(row, k);
        let hi = NEPTUNE_MAP16TO6[(byte >> 4) as usize];
        let lo = NEPTUNE_MAP16TO6[(byte & 0x0F) as usize];
        if hi < 0 || lo < 0 {
            return Vec::new();
        }
        base6[count] = (6 * hi as u8) + lo as u8;
        count += 1;
        k += 8;
    }
    let mut bits = crate::decoders::ism::bitbuffer::BitRow::new();
    for value in base6 {
        for shift in (0..5).rev() {
            bits.push_bit((value >> shift) & 1);
        }
    }
    let b = row_bytes(&bits, 13);
    let id = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);
    let unkn1 = b[4] >> 4;
    let metertype = b[4] & 0x0F;
    let unkn2 = b[5] >> 5;
    let nouse = ((b[5] >> 1) & 0x0F) >> 1;
    let backflow = b[5] & 0x03;
    let mut consumption = (u32::from(b[9] >> 5) << 24)
        | (u32::from(b[6]) << 16)
        | (u32::from(b[7]) << 8)
        | u32::from(b[8]);
    if is_bcd {
        let mut bcd = 0u32;
        for i in (0..6).rev() {
            let digit = (consumption >> (4 * i)) & 0x0F;
            if digit > 9 {
                return Vec::new();
            }
            bcd = bcd * 10 + digit;
        }
        consumption = bcd;
    }
    let leak = ((b[9] >> 1) & 0x0F) >> 1;
    let leaknow = b[9] & 0x03;
    let extra = format!("{:02x}{:02x}{:02x}", b[10], b[11], b[12]);
    vec![make(if is_bcd { "Neptune-R900BCD" } else { "Neptune-R900" })
        .device(id.to_string())
        .extra("unkn1", unkn1.to_string())
        .extra("metertype", metertype.to_string())
        .extra("unkn2", unkn2.to_string())
        .extra("nouse", nouse.to_string())
        .extra("backflow", backflow.to_string())
        .extra("consumption", consumption.to_string())
        .extra("leak", leak.to_string())
        .extra("leaknow", leaknow.to_string())
        .extra("extra", extra)
        .raw(&b)]
}

pub fn neptune_r900(bb: &BitBuffer) -> Vec<Decoded> {
    neptune_r900_common(bb, false)
}

pub fn neptune_r900bcd(bb: &BitBuffer) -> Vec<Decoded> {
    neptune_r900_common(bb, true)
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pcm(500.0, 0.0, 1500.0)
            },
            rainpoint,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 80.0,
                ..OokSpec::pcm(320.0, 700.0, 1000.0)
            },
            rainpoint_hcs012arf,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 56.0,
                ..OokSpec::pcm(225.0, 0.0, 1000.0)
            },
            power_smart,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 104.0,
                ..OokSpec::pcm(417.0, 1000.0, 6000.0)
            },
            proflame2,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 50.0,
                ..OokSpec::pcm(200.0, 0.0, 2500.0)
            },
            sainlogic_sa8,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 7.5,
                ..OokSpec::pcm(30.0, 0.0, 320.0)
            },
            neptune_r900,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 7.5,
                ..OokSpec::pcm(30.0, 0.0, 320.0)
            },
            neptune_r900bcd,
        ),
    ]
}
