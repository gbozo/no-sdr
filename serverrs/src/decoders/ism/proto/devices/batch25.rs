//! Batch 25 of the native rtl_433 device port: KeeLoq remotes, RadioHead
//! ASK, Risco/Oria/Oldham sensors and power meters.
//!
//! `SKIPPED: kidde_smoke` (needs a multi-start DMC search; disabled upstream),
//! `fs20` (stateful preamble search and extension frames).

use crate::decoders::ism::bitbuffer::{
    differential_manchester_decode, manchester_decode, BitBuffer, BitRow, OokSpec,
};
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

/// Baldr HCS528ARF pool thermometer (OOK_PULSE_PCM).
pub fn baldr_hcs528arf(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 4, 179) else {
        return Vec::new();
    };
    if row.bits > 179 {
        return Vec::new();
    }
    let mut decoded = manchester_decode(row, 0, 176);
    if decoded.bits < 88 {
        return Vec::new();
    }
    decoded.invert();
    let mut b = row_bytes(&decoded, 11);
    reflect_bytes(&mut b);
    if b[0] != 0xA5 {
        return Vec::new();
    }
    let sum = add_bytes(&b[1..10]);
    if (sum & 0xFF) as u8 != b[10] {
        return Vec::new();
    }
    let id = (u32::from(b[4]) << 24)
        | (u32::from(b[3]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[1]);
    let battery_low = (b[5] & 0x02) >> 1;
    let raw = (u16::from(b[8] & 0x0F) << 8) | u16::from(b[7]);
    vec![make("Baldr-HCS528ARF")
        .device(format!("{id:08x}"))
        .extra("battery_ok", bool_int(battery_low == 0))
        .extra("temperature_F", format!("{:.1}", f64::from(raw) * 0.1))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// Oria WA150KM fridge/freezer thermometer (OOK_PULSE_PCM, inverted).
pub fn oria_wa150km(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.iter().find(|r| r.bits == 227) else {
        return Vec::new();
    };
    let b = row_bytes(row, 29);
    if b[0] != 0xAA || b[1] != 0xAA || b[2] != 0xAA || b[28] != 0x69 {
        return Vec::new();
    }
    let mut row = row.clone();
    row.invert();
    let manchester = manchester_decode(&row, 0, 227);
    if manchester.bits < 192 {
        return Vec::new();
    }
    let m = row_bytes(&manchester, 24);
    let reflect4 = |n: u8| ((n & 1) << 3) | ((n & 2) << 1) | ((n & 4) >> 1) | ((n & 8) >> 3);
    let nibble = |k: usize| {
        let byte = m[k / 2];
        if k % 2 == 0 {
            (byte >> 4) & 0x0F
        } else {
            byte & 0x0F
        }
    };
    let mut sum = 0u8;
    for i in 0..15 {
        sum = sum.wrapping_add(reflect4(nibble(7 + i)));
    }
    let chk_recv = reflect4(nibble(22)) | (reflect4(nibble(23)) << 4);
    if sum != chk_recv {
        return Vec::new();
    }
    let mut b = m;
    reflect_bytes(&mut b);
    let channel = ((b[5] >> 4) & 0x0F) + 1;
    let id = b[6];
    let mut temperature = f64::from((b[8] >> 4) & 0x0F) * 10.0
        + f64::from(b[8] & 0x0F)
        + f64::from((b[7] >> 4) & 0x0F) * 0.1;
    if b[9] & 0x08 != 0 {
        temperature = -temperature;
    }
    vec![make("Oria-WA150KM")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .reading(IsmQuantity::TempC, temperature)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

const RH_SYMBOLS: [u8; 16] = [
    0x0D, 0x0E, 0x13, 0x15, 0x16, 0x19, 0x1A, 0x1C, 0x23, 0x25, 0x26, 0x29, 0x2A, 0x2C, 0x32, 0x34,
];

fn symbol_6to4(symbol: u8) -> u8 {
    RH_SYMBOLS.iter().position(|v| *v == symbol).unwrap_or(0xFF) as u8
}

fn radiohead_extract(row: &BitRow) -> Option<Vec<u8>> {
    let preamble = [0x55, 0x55, 0x55, 0x51, 0xCD];
    let pos = row.find_pattern(&preamble, 40)?;
    if pos + 40 >= row.bits {
        return None;
    }
    let mut payload = vec![0u8; 67];
    let mut nb = 0usize;
    let mut msg_len = 64usize;
    let mut at = pos + 40;
    while at < row.bits && nb < msg_len {
        let mut rx = [get_byte(row, at), get_byte(row, at + 8)];
        rx[0] = reverse8(rx[0]);
        rx[1] = reverse8(rx[1]);
        rx[1] = ((rx[1] & 0x0F) << 2) + (rx[0] >> 6);
        rx[0] &= 0x3F;
        let hi = symbol_6to4(rx[0]);
        let lo = symbol_6to4(rx[1]);
        if hi > 0x0F || lo > 0x0F {
            return None;
        }
        let byte = (hi << 4) | lo;
        payload[nb] = byte;
        if nb == 0 {
            msg_len = byte as usize;
            if msg_len < 2 || msg_len > 64 {
                break;
            }
        }
        nb += 1;
        at += 12;
    }
    if msg_len < 2 || msg_len > 64 || nb < msg_len {
        return None;
    }
    let crc = (u16::from(payload[msg_len - 1]) << 8) | u16::from(payload[msg_len - 2]);
    let calc = !crc16le(0x8408, 0xFFFF, &payload[..msg_len - 2]);
    if calc != crc {
        return None;
    }
    payload.truncate(msg_len);
    Some(payload)
}

/// RadioHead ASK generic protocol (OOK_PULSE_PCM).
pub fn radiohead_ask(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some(p) = radiohead_extract(row) else {
        return Vec::new();
    };
    if p.len() < 8 {
        return Vec::new();
    }
    let data_len = p.len() - 4 - 3;
    if data_len == 0 {
        return Vec::new();
    }
    vec![make("RadioHead-ASK")
        .extra("len", data_len.to_string())
        .extra("to", p[1].to_string())
        .extra("from", p[2].to_string())
        .extra("id", p[3].to_string())
        .extra("flags", p[4].to_string())
        .extra(
            "payload",
            p[5..5 + data_len]
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(" "),
        )
        .extra("mic", "CRC")
        .raw(&p)]
}

/// Sensible Living Mini-Plant moisture sensor (OOK_PULSE_PCM).
pub fn sensible_living(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some(p) = radiohead_extract(row) else {
        return Vec::new();
    };
    if p.len() < 11 {
        return Vec::new();
    }
    let module_id = (u16::from(p[2]) << 8) | u16::from(p[3]);
    let sensor_value = (u16::from(p[7]) << 8) | u16::from(p[8]);
    let battery_mv = ((u16::from(p[9]) << 8) | u16::from(p[10])) * 10;
    vec![make("SensibleLiving-Moisture")
        .extra("house_id", p[1].to_string())
        .extra("module_id", module_id.to_string())
        .extra("sensor_type", p[4].to_string())
        .extra("sensor_count", p[5].to_string())
        .extra("alarms", p[6].to_string())
        .extra("sensor_value", sensor_value.to_string())
        .extra("battery_mV", battery_mv.to_string())
        .extra("mic", "CRC")
        .raw(&p)]
}

fn gray_decode(mut n: u32) -> u32 {
    let mut p = n;
    while {
        n >>= 1;
        n != 0
    } {
        p ^= n;
    }
    p
}

/// Risco 2-way Agility PIR (OOK_PULSE_PCM).
pub fn risco_agility(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let Some(pos) = row.find_pattern(&[0x55, 0x5A], 16) else {
        return Vec::new();
    };
    let decoded = differential_manchester_decode(row, pos + 16, 16 * 8);
    if decoded.bits < 128 {
        return Vec::new();
    }
    let mut b = row_bytes(&decoded, 16);
    if crc16(0x8005, 0x8181, &b) != 0 {
        return Vec::new();
    }
    if (u16::from(b[0]) << 8) | u16::from(b[1]) != 0xFF60 {
        return Vec::new();
    }
    let id = (u32::from(b[6]) << 16) | (u32::from(b[7]) << 8) | u32::from(b[8]);
    reflect_bytes(&mut b);
    let state = gray_decode(u32::from(b[12] & 0x0F));
    let tamper = (state & 0x04) >> 2;
    let motion = (state & 0x02) >> 1;
    let low_batt = (gray_decode(u32::from((b[12] & 0xF0) >> 4)) & 0x08) >> 3;
    let counter_raw = (u16::from(b[5]) << 8) | u16::from(b[4]);
    let counter = gray_decode(u32::from(counter_raw));
    vec![make("Risco-RWX95P")
        .device(id.to_string())
        .extra("counter", counter.to_string())
        .extra("tamper", bool_int(tamper != 0))
        .extra("motion", bool_int(motion != 0))
        .extra("battery_ok", bool_int(low_batt == 0))
        .extra("mic", "CRC")
        .raw(&b)]
}

/// Rosstech DCU-706 spa controller (OOK_PULSE_PCM).
pub fn rosstech_dcu706(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 55 || row.bits > 300 {
        return Vec::new();
    }
    let start = row
        .find_pattern(&[0xDD, 0x40], 11)
        .or_else(|| row.find_pattern(&[0xCD, 0x00], 11));
    let Some(start) = start else {
        return Vec::new();
    };
    if start + 55 > row.bits {
        return Vec::new();
    }
    let msg = get_bytes(row, start, 7);
    let mut b = [0u8; 5];
    if uart_8o1(row, start, 55, &mut b) != 5 {
        return Vec::new();
    }
    let calculated = 0xFF ^ xor_bytes(&b[..4]);
    if calculated != b[4] {
        return Vec::new();
    }
    let id = (u16::from(b[1]) << 8) | u16::from(b[2]);
    vec![make("Rosstech-Spa")
        .device(format!("{id:04x}"))
        .extra("msg_type", if b[0] == 0xBA { "Data" } else { "Bond" })
        .extra("temperature_F", b[3].to_string())
        .extra("mic", "CHECKSUM")
        .raw(&msg)]
}

/// GangQi alarm system remote (OOK_PULSE_PWM, inverted).
pub fn gangqi(bb: &BitBuffer) -> Vec<Decoded> {
    for source in &bb.rows {
        if source.bits != 34 {
            continue;
        }
        let mut row = source.clone();
        row.invert();
        let b = row_bytes(&row, 5);
        if b[2] >> 4 != 0xD || b[4] & 0xC0 != 0 {
            continue;
        }
        let sum = b[3];
        let add = b[0].wrapping_add(b[1]).wrapping_add(b[2]);
        if sum != 0xC8u8.wrapping_sub(add) && sum != 0x02u8.wrapping_add(add) {
            continue;
        }
        let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
        return vec![make("GangQi-Remote")
            .device(format!("{id:04x}"))
            .extra("button", format!("{:x}", b[2] & 0x0F))
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }
    Vec::new()
}

/// Microchip HCS200/HCS300 KeeLoq remote (OOK or FSK PWM).
pub fn hcs200(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 2 || bb.rows[0].bits != 12 || bb.rows[1].bits != 66 {
        return Vec::new();
    }
    let p = row_bytes(&bb.rows[0], 2);
    if p[0] != 0xFF || p[1] & 0xF0 != 0xF0 {
        return Vec::new();
    }
    let b = row_bytes(&bb.rows[1], 9);
    if b[1..].iter().all(|v| *v == 0xFF) {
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
    let btn = b[7] & 0x0F;
    let btn_num = (btn & 0x08) | ((btn & 0x01) << 2) | (btn & 0x02) | ((btn & 0x04) >> 2);
    let learn = btn == 0x0F;
    let battery_low = b[8] & 0x80 == 0x80;
    let repeat = b[8] & 0x40 == 0x40;
    vec![make("Microchip-HCS200")
        .device(format!("{serial:07X}"))
        .extra("battery_ok", bool_int(!battery_low))
        .extra("button", btn_num.to_string())
        .extra("learn", bool_int(learn))
        .extra("repeat", bool_int(repeat))
        .extra("encrypted", format!("{encrypted:08X}"))
        .raw(&b)]
}

fn hcs362_crc(b: &[u8]) -> u8 {
    let mut crc0 = 0u8;
    let mut crc1 = 0u8;
    for n in 0..65 {
        let d = (b[n / 8] >> (7 - (n % 8))) & 1;
        let next_crc1 = crc0 ^ d;
        let next_crc0 = crc0 ^ d ^ crc1;
        crc0 = next_crc0;
        crc1 = next_crc1;
    }
    (crc1 << 1) | crc0
}

/// Microchip HCS362 KeeLoq PWM/MC remote.
pub fn hcs362_pwm(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 2 || bb.rows[0].bits != 12 || bb.rows[1].bits != 69 {
        return Vec::new();
    }
    let p = row_bytes(&bb.rows[0], 2);
    if p[0] != 0xFF || p[1] & 0xF0 != 0xF0 {
        return Vec::new();
    }
    let b = row_bytes(&bb.rows[1], 9);
    hcs362_common(&b)
}

/// Microchip HCS362 KeeLoq Manchester-coded remote.
pub fn hcs362_mc(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 2
        || !(16..=28).contains(&bb.rows[0].bits)
        || !(142..=148).contains(&bb.rows[1].bits)
    {
        return Vec::new();
    }
    let p = row_bytes(&bb.rows[0], 3);
    if p[0] != 0xAA || p[1] != 0xAA || p[2] != 0xAA {
        return Vec::new();
    }
    let src = &bb.rows[1];
    let bsrc = row_bytes(src, 1);
    if bsrc[0] & 0xC0 != 0x80 {
        return Vec::new();
    }
    let mut msg = manchester_decode(src, 2, 72);
    if msg.bits < 70 {
        return Vec::new();
    }
    msg.invert();
    let b = row_bytes(&msg, 9);
    hcs362_common(&b)
}

fn hcs362_common(b: &[u8]) -> Vec<Decoded> {
    if b[1..].iter().all(|v| *v == 0xFF) {
        return Vec::new();
    }
    let actual_crc = ((b[8] >> 6) & 1) | (((b[8] >> 5) & 1) << 1);
    if actual_crc != hcs362_crc(b) {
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
    let btn = b[7] & 0x0F;
    let btn_num = (btn & 0x08) | ((btn & 0x01) << 2) | (btn & 0x02) | ((btn & 0x04) >> 2);
    let battery_low = b[8] & 0x80 == 0x80;
    let queue = ((b[8] >> 4) & 1) | (((b[8] >> 3) & 1) << 1);
    vec![make("Microchip-HCS362")
        .device(format!("{serial:07X}"))
        .extra("battery_ok", bool_int(!battery_low))
        .extra("button", btn_num.to_string())
        .extra("repeat", queue.to_string())
        .extra("encrypted", format!("{encrypted:08X}"))
        .extra("mic", "CRC")
        .raw(b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 80.0,
                ..OokSpec::pcm(320.0, 700.0, 1000.0)
            },
            baldr_hcs528arf,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 120.0,
                ..OokSpec::pcm(490.0, 1500.0, 4000.0)
            },
            oria_wa150km,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pcm(500.0, 0.0, 2500.0)
            },
            radiohead_ask,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::pcm(1000.0, 0.0, 5000.0)
            },
            sensible_living,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 44.0,
                ..OokSpec::pcm(175.0, 0.0, 1000.0)
            },
            risco_agility,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 50.0,
                ..OokSpec::pcm(200.0, 0.0, 2000.0)
            },
            rosstech_dcu706,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 300.0,
                ..OokSpec::pwm(500.0, 1200.0, 2000.0, 5000.0)
            },
            gangqi,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 152.0,
                ..OokSpec::pwm(370.0, 772.0, 1500.0, 9000.0)
            },
            hcs200,
        ),
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 152.0,
                ..OokSpec::pwm(370.0, 772.0, 1500.0, 9000.0)
            },
            hcs200,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 50.0,
                ..OokSpec::pwm(200.0, 400.0, 550.0, 900.0)
            },
            hcs362_pwm,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 50.0,
                ..OokSpec::pcm(214.0, 600.0, 900.0)
            },
            hcs362_mc,
        ),
    ]
}
