//! Batch 6: PIWM-DC devices.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// simplisafe.c — SimpliSafe sensors, keypad and commands
// ---------------------------------------------------------------------------
fn simplisafe_id(b: &[u8]) -> String {
    (3..=7)
        .map(|i| {
            let c = reverse8(b[i]);
            if (32..=126).contains(&c) {
                char::from(c)
            } else {
                '?'
            }
        })
        .collect()
}

pub fn simplisafe(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 90) else {
        return Vec::new();
    };
    if row.bits != 92 {
        return Vec::new();
    }
    let mut b = row_bytes(row, 12);
    if b[0] != 0xCC || b[1] != 0x5F {
        return Vec::new();
    }
    for byte in &mut b {
        *byte = !*byte;
    }
    let id = simplisafe_id(&b);
    match b[2] {
        0x88 => {
            let seq = reverse8(b[8]);
            let state = reverse8(b[9]);
            let csum = reverse8(b[10]);
            if seq.wrapping_add(state) != csum {
                return Vec::new();
            }
            let text = match state {
                1 => "Contact Open",
                2 => "Contact Closed",
                3 => "Alarm Off",
                _ => "",
            };
            vec![make("SimpliSafe-Sensor")
                .device(id)
                .extra("seq", seq.to_string())
                .extra("state", state.to_string())
                .extra("extradata", text)
                .raw(&b)]
        }
        0x66 => {
            let pina = reverse8(b[10]);
            let pinb = reverse8(b[11]);
            let extradata = format!(
                "Disarm Pin: {:x}{:x}{:x}{:x}",
                pina & 0x0F,
                pina >> 4,
                pinb & 0x0F,
                pinb >> 4
            );
            vec![make("SimpliSafe-Keypad")
                .device(id)
                .extra("seq", b[9].to_string())
                .extra("extradata", extradata)
                .raw(&b)]
        }
        0x44 => {
            let extradata = match b[10] {
                0x6A => "Arm System - Away",
                0xCA => "Arm System - Home",
                0x3A => "Arm System - Canceled",
                0x2A => "Keypad Panic Button",
                0x86 => "Keypad Menu Button",
                _ => return Vec::new(),
            };
            vec![make("SimpliSafe-Keypad")
                .device(id)
                .extra("seq", b[9].to_string())
                .extra("extradata", extradata)
                .raw(&b)]
        }
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// cmr113.c — Clipsal CMR113 cent-a-meter
// ---------------------------------------------------------------------------
pub fn cmr113(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if !(350..=450).contains(&row.bits) {
        return Vec::new();
    }
    let head = row_bytes(row, 4);
    if head[0] != 0xB0 || head[1] != 0 || head[2] != 0 {
        return Vec::new();
    }

    let mut decoded = crate::decoders::ism::bitbuffer::BitRow::new();
    let mut start = 0usize;
    let mut bit = 0u8;
    while start + 3 < row.bits {
        let v = get_bits(row, start, 3) as u8;
        if v >> 1 == 0 {
            start += 2;
            decoded.push_bit(bit);
        } else if v == 0b011 {
            start += 3;
            bit ^= 1;
            decoded.push_bit(bit);
        } else if start == 0 {
            start += 1;
        } else {
            return Vec::new();
        }
    }
    if decoded.bits < 2 * 83 + 2 {
        return Vec::new();
    }
    let first = get_bytes(&decoded, 0, 11);
    let second = get_bytes(&decoded, 83 + 2, 11);
    if first != second {
        return Vec::new();
    }
    let mut currents = [0.0f64; 3];
    for (i, slot) in currents.iter_mut().enumerate() {
        let mut buf = get_bytes(&decoded, 36 + i * 10, 2);
        reflect_bytes(&mut buf);
        *slot = (f64::from(buf[0]) + f64::from(u16::from(buf[1] & 0x3) << 8)) * 0.1;
    }
    vec![make("Clipsal-CMR113")
        .reading(IsmQuantity::CurrentA, currents[0])
        .extra("current_2_A", format!("{:.1}", currents[1]))
        .extra("current_3_A", format!("{:.1}", currents[2]))
        .raw(&get_bytes(&decoded, 0, decoded.bits.div_ceil(8)))]
}

// ---------------------------------------------------------------------------
// hcs361.c — Microchip HCS361 KeeLoq remotes (PWM, four timing variants)
// ---------------------------------------------------------------------------
pub fn hcs361(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 2 || bb.rows[1].bits != 67 {
        return Vec::new();
    }
    let preamble = &bb.rows[0];
    match preamble.bits {
        6 => {
            if preamble.bytes.first().copied().unwrap_or(0) != 0xFC {
                return Vec::new();
            }
        }
        7 => {
            if preamble.bytes.first().copied().unwrap_or(0) != 0xFE {
                return Vec::new();
            }
        }
        12 => {
            let p = (u16::from(preamble.bytes.first().copied().unwrap_or(0)) << 8)
                | u16::from(preamble.bytes.get(1).copied().unwrap_or(0));
            if p != 0xAAA0 && p != 0xFFF0 {
                return Vec::new();
            }
        }
        _ => {}
    }
    let b = row_bytes(&bb.rows[1], 9);
    if b.iter().all(|v| *v == 0xFF) {
        return Vec::new();
    }
    let mut crc = 0u8;
    let mut crc_bat_low = 0u8;
    for i in 0..65 {
        let bit = (b[i / 8] >> (7 - (i % 8))) & 1;
        let crc_bit = ((crc >> 1) ^ bit) & 1;
        if i == 64 {
            let crc_bit_bat_low = ((crc >> 1) ^ (1 - bit)) & 1;
            crc_bat_low = crc_bit_bat_low | (((crc_bit_bat_low ^ crc) << 1) & 2);
        }
        crc = crc_bit | (((crc_bit ^ crc) << 1) & 2);
    }
    let actual = (b[8] >> 5) & 0x3;
    if actual != crc && actual != crc_bat_low {
        return Vec::new();
    }
    let encrypted = (u32::from(reverse8(b[3])) << 24)
        | (u32::from(reverse8(b[2])) << 16)
        | (u32::from(reverse8(b[1])) << 8)
        | u32::from(reverse8(b[0]));
    let serial = (u32::from(reverse8(b[7] & 0xF0)) << 24)
        | (u32::from(reverse8(b[6])) << 16)
        | (u32::from(reverse8(b[5])) << 8)
        | u32::from(reverse8(b[4]));
    if serial == 0 {
        return Vec::new();
    }
    let btn = b[7] & 0x0F;
    let btn_num = (btn & 0x08) | ((btn & 0x01) << 2) | (btn & 0x02) | ((btn & 0x04) >> 2);
    let battery_ok = (b[8] & 0x80) == 0x80;
    vec![make("Microchip-HCS361")
        .device(format!("{serial:08X}"))
        .extra("battery", if battery_ok { "ok" } else { "low" })
        .extra("button", btn_num.to_string())
        .extra("encrypted", format!("{encrypted:08X}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tfa_30_3307.c — TFA WeatherHub wind sensor (RZI + PSK/NRZS/G3RUH)
// ---------------------------------------------------------------------------
fn crc32_msb(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub fn tfa_30_3307(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let mut last_bit = 0u32;
    let mut psk = 0u32;
    let mut last_psk = 0u32;
    let mut nrzs = 0u32;
    let mut lfsr = 0u32;
    let mut sr = 0u32;
    let mut sr_cnt: i32 = -1;
    let mut rdata = [0u8; 48];
    let mut byte_cnt = 0usize;

    for i in 0..row.bits {
        if byte_cnt >= rdata.len() {
            break;
        }
        let bit = u32::from(row.get_bit(i));
        if bit == last_bit {
            psk = 1 - psk;
        }
        if psk == last_psk {
            nrzs = 1 - nrzs;
        }
        last_bit = bit;
        last_psk = psk;
        let descrambled = nrzs ^ ((lfsr >> 16) & 1) ^ ((lfsr >> 11) & 1);
        lfsr = (lfsr << 1) | nrzs;
        sr = (sr >> 1) | ((descrambled & 1) << 31);
        if sr == 0x2BD4_2D4B {
            sr_cnt = 0;
            rdata[0] = (sr & 0xFF) as u8;
            rdata[1] = ((sr >> 8) & 0xFF) as u8;
            rdata[2] = ((sr >> 16) & 0xFF) as u8;
            byte_cnt = 3;
        }
        if sr_cnt == 0 && byte_cnt < rdata.len() {
            rdata[byte_cnt] = ((sr >> 24) & 0xFF) as u8;
            byte_cnt += 1;
        }
        if sr_cnt >= 0 {
            sr_cnt = (sr_cnt + 1) & 7;
        }
    }
    if byte_cnt < 12 {
        return Vec::new();
    }
    let plen = usize::from(rdata[4]);
    if plen < 11 || plen + 4 > byte_cnt || rdata[5] != 0x0B {
        return Vec::new();
    }
    let crc = crc32_msb(0xE772_0AE4, &rdata[4..plen]);
    let crc_msg = (u32::from(rdata[plen]) << 24)
        | (u32::from(rdata[plen + 1]) << 16)
        | (u32::from(rdata[plen + 2]) << 8)
        | u32::from(rdata[plen + 3]);
    if crc != crc_msg {
        return Vec::new();
    }
    let mut id = 0u64;
    for byte in &rdata[5..11] {
        id = (id << 8) | u64::from(*byte);
    }
    if plen < 18 {
        return Vec::new();
    }
    let msg = &rdata[11..plen];
    let v = (u32::from(msg[3]) << 24)
        | (u32::from(msg[4]) << 16)
        | (u32::from(msg[5]) << 8)
        | u32::from(msg[6]);
    let direction = 22.5 * f64::from(v >> 28);
    let speed = (f64::from((v >> 16) & 0xFF) + 256.0 * f64::from((v >> 25) & 1)) / 10.0;
    let gust = (f64::from((v >> 8) & 0xFF) + 256.0 * f64::from((v >> 24) & 1)) / 10.0;
    vec![make("TFA-303307")
        .device(format!("{:06x}{:06x}", id >> 24, id & 0xFFFFFF))
        .reading(IsmQuantity::WindDirDeg, direction)
        .reading(IsmQuantity::WindAvgMs, speed)
        .reading(IsmQuantity::WindGustMs, gust)
        .extra("mic", "CRC")
        .raw(&rdata[..plen + 4])]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                ..OokSpec::piwm_dc(500.0, 1000.0, 2200.0)
            },
            simplisafe,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                sync_us: 2028.0,
                ..OokSpec::piwm_dc(480.0, 976.0, 2069.0)
            },
            cmr113,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 140.0,
                sync_us: 4000.0,
                ..OokSpec::pwm(400.0, 800.0, 1200.0, 7200.0)
            },
            hcs361,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 70.0,
                sync_us: 2000.0,
                ..OokSpec::pwm(200.0, 400.0, 600.0, 13600.0)
            },
            hcs361,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 140.0,
                ..OokSpec::pwm(200.0, 400.0, 1200.0, 6800.0)
            },
            hcs361,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 70.0,
                ..OokSpec::pwm(100.0, 200.0, 600.0, 6600.0)
            },
            hcs361,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 140.0,
                sync_us: 4000.0,
                gap_limit_us: 4000.0,
                ..OokSpec::piwm_dc(400.0, 800.0, 45600.0)
            },
            hcs361,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 70.0,
                sync_us: 2000.0,
                gap_limit_us: 2000.0,
                ..OokSpec::piwm_dc(200.0, 400.0, 45200.0)
            },
            hcs361,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::rzi(30.0, 167.0, 500.0)
            },
            tfa_30_3307,
        ),
    ]
}
