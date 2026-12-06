//! Batch 5: line codes that were not covered by the first registry.
//!
//! These use the DMC and NRZS slicers added to `bitbuffer.rs`. Keeping them
//! together makes the line-code assumptions visible in one place.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// wt450.c — WT450 / WT260H / WT405H (DMC)
// ---------------------------------------------------------------------------
pub fn wt450(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 36 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[0] >> 4 != 0xC {
        return Vec::new();
    }
    let mut parity = xor_bytes(&b);
    parity ^= parity >> 4;
    parity ^= parity >> 2;
    if parity & 0x3 != 0 {
        return Vec::new();
    }

    let house = b[0] & 0x0F;
    let channel = (b[1] >> 6) + 1;
    let battery_low = b[1] & 0x08;
    let humidity = ((b[1] & 0x07) << 4) | (b[2] >> 4);
    let temp_whole = (b[2] << 4) | (b[3] >> 4);
    let temp_fraction = b[3] & 0x0F;
    let temp = f64::from(temp_whole) - 50.0 + f64::from(temp_fraction) / 16.0;
    let seq = b[4] >> 6;

    if humidity > 100 || !(-35.0..=75.0).contains(&temp) {
        return Vec::new();
    }
    vec![make("WT450-TH")
        .device(house.to_string())
        .reading(IsmQuantity::TempC, temp)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("channel", channel.to_string())
        .extra("battery", if battery_low == 0 { "ok" } else { "low" })
        .extra("seq", seq.to_string())
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fordremote.c — Ford car key (DMC)
// ---------------------------------------------------------------------------
pub fn fordremote(bb: &BitBuffer) -> Vec<Decoded> {
    for i in 3..bb.rows.len() {
        let row = &bb.rows[i];
        if row.bits < 78 {
            continue;
        }
        let (a, b, c) = (&bb.rows[i - 3], &bb.rows[i - 2], &bb.rows[i - 1]);
        if a.bits != 1 || c.bits != 1 || b.bits != 9 || b.bytes.first() != Some(&0) {
            continue;
        }
        let bytes = row_bytes(row, 8);
        let id = (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]);
        return vec![make("Ford-CarRemote")
            .device(id.to_string())
            .extra("code", bytes[7].to_string())
            .raw(&bytes)];
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// klimalogg.c — Klimalogg (NRZS)
// ---------------------------------------------------------------------------
pub fn klimalogg(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 11 * 8 {
        return Vec::new();
    }
    let Some(pos) = row.find_pattern(&[0xB4, 0x2B], 16) else {
        return Vec::new();
    };
    let start = pos + 16;
    if start + 9 * 8 > row.bits {
        return Vec::new();
    }
    let mut b = get_bytes(row, start, 9);
    if b[7] != 0x6A {
        return Vec::new();
    }
    reflect_bytes(&mut b);
    if crc8(0x31, 0, &b) != 0 {
        return Vec::new();
    }
    let id = (u16::from(b[0] & 0x7F) << 8) | u16::from(b[1]);
    let raw = u16::from(b[2] & 0x0F) * 100 + u16::from(b[3] >> 4) * 10 + u16::from(b[3] & 0x0F);
    let temp = (f64::from(raw) - 400.0) * 0.1;
    let mut humidity = b[4] & 0x7F;
    if humidity == 0x6A {
        humidity = 100;
    }
    let battery_low = (b[5] & 0x80) >> 7;
    let seq = (b[6] & 0xF0) >> 4;
    vec![make("Klimalogg-Pro")
        .device(format!("{id:04x}"))
        .reading(IsmQuantity::TempC, temp)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("battery", if battery_low == 0 { "ok" } else { "low" })
        .extra("sequence_nr", seq.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// norgo.c — Norgo NGE101 energy meter (DMC)
// ---------------------------------------------------------------------------
const NORGO_TAPS: [u16; 15] = [
    0x4880, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x2080, 0x4000, 0x4000,
    0x4000, 0x4000, 0x4000, 0x4000,
];

fn norgo_next_mask(mask: u32) -> u16 {
    let mut n_mask = (mask >> 1) as u16;
    for (i, tap) in NORGO_TAPS.iter().enumerate() {
        if mask & (1 << i) != 0 {
            n_mask ^= tap;
        }
    }
    n_mask
}

fn norgo_checksum(data: &[u8], datalen: usize) -> u8 {
    let mut mask = 0x0001u32;
    let mut chks = 0u16;
    for i in (8..datalen).rev() {
        mask = u32::from(norgo_next_mask(mask));
        if (data[i / 8] >> (i % 8)) & 1 != 0 {
            chks ^= mask as u16;
        }
    }
    (chks >> 8) as u8
}

pub fn norgo(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if !matches!(row.bits, 55 | 56 | 71 | 72) {
        return Vec::new();
    }
    let mut b = row_bytes(row, row.bits.div_ceil(8));
    if b[0] != !0xFA {
        return Vec::new();
    }
    let xor_len = (row.bits - 15) / 8;
    if xor_bytes(&b[1..1 + xor_len.min(b.len() - 1)]) != 0xFF {
        return Vec::new();
    }
    for byte in &mut b {
        *byte = !*byte;
    }
    reflect_bytes(&mut b);
    let device_id = ((b[1] & 0xF0) >> 4) | ((b[2] & 0x0F) << 4);
    let channel = ((b[1] & 0x0E) >> 1) + 1;

    if b[1] & 1 == 0 {
        if norgo_checksum(&b, 5 * 8) != b[6] {
            return Vec::new();
        }
        let gap = u32::from(b[2] >> 4)
            | (u32::from(b[3]) << 4)
            | (u32::from(b[4] & 0x7F) << 12);
        vec![make("Norgo-NGE101")
            .device(device_id.to_string())
            .extra("channel", channel.to_string())
            .extra("gap", gap.to_string())
            .extra("mic", "CRC")
            .raw(&b)]
    } else {
        if norgo_checksum(&b, 7 * 8) != b[8] {
            return Vec::new();
        }
        let impulses = u64::from(b[2] >> 4)
            | (u64::from(b[3]) << 4)
            | (u64::from(b[4]) << 12)
            | (u64::from(b[5]) << 20)
            | (u64::from(b[6] & 0x3F) << 28);
        let low_battery = (b[6] & 0x40) >> 6;
        vec![make("Norgo-NGE101")
            .device(device_id.to_string())
            .extra("channel", channel.to_string())
            .extra("impulses", (impulses as u32).to_string())
            .extra("battery", if low_battery == 0 { "ok" } else { "low" })
            .extra("mic", "CRC")
            .raw(&b)]
    }
}

// ---------------------------------------------------------------------------
// funkbus.c — Funkbus / Instafunk remote (DMC)
// ---------------------------------------------------------------------------
fn reflect_field(row: &crate::decoders::ism::bitbuffer::BitRow, start: usize, len: usize) -> u32 {
    let mut out = 0u32;
    for i in 0..len {
        if row.get_bit(start + i) != 0 {
            out |= 1 << i;
        }
    }
    out
}

fn funkbus_checksum(row: &crate::decoders::ism::bitbuffer::BitRow, len: usize) -> u8 {
    let full = len / 8;
    let bits_left = len % 8;
    let mut bytes = get_bytes(row, 0, full);
    let mut xor_byte = xor_bytes(&bytes);
    if bits_left > 0 {
        let mask = 0xFFu8 << (8 - bits_left);
        xor_byte ^= get_byte(row, full * 8) & mask;
    }
    bytes.clear();
    let nibble = (xor_byte >> 4) ^ (xor_byte & 0x0F);
    let mut result = 0u8;
    if nibble & 0x8 != 0 {
        result ^= 0x8C;
    }
    if nibble & 0x4 != 0 {
        result ^= 0x32;
    }
    if nibble & 0x2 != 0 {
        result ^= 0xC8;
    }
    if nibble & 0x1 != 0 {
        result ^= 0x23;
    }
    (result & 0x0F) | (parity8(xor_byte) << 4)
}

pub fn funkbus(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits < 48 {
            continue;
        }
        let typ = reflect_field(row, 0, 4);
        let subtype = reflect_field(row, 4, 4);
        if typ != 0x4 || subtype != 0x3 {
            continue;
        }
        let sn = reflect_field(row, 8, 20);
        let bat = reflect_field(row, 30, 1);
        let command = reflect_field(row, 33, 3);
        let group = reflect_field(row, 36, 2);
        let action = reflect_field(row, 39, 2);
        let repeat = reflect_field(row, 41, 1);
        let longpress = reflect_field(row, 42, 1);
        let parity = reflect_field(row, 43, 1);
        let check = reflect_field(row, 44, 4);
        let checksum = funkbus_checksum(row, 43);
        if check != (u32::from(reverse8(checksum) >> 4))
            || parity != u32::from(checksum >> 4)
        {
            continue;
        }
        return vec![make("Funkbus-Remote")
            .device(sn.to_string())
            .extra("battery", if bat == 0 { "ok" } else { "low" })
            .extra("command", command.to_string())
            .extra("group", group.to_string())
            .extra("action", action.to_string())
            .extra("repeat", repeat.to_string())
            .extra("longpress", longpress.to_string())
            .extra("mic", "CHECKSUM")
            .raw(&row_bytes(row, row.bits.div_ceil(8)))];
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// vaillant_vrt340f.c — Vaillant VRT340f (DMC + bit stuffing)
// ---------------------------------------------------------------------------
fn vaillant_checksum(b: &[u8], from: usize, to: usize, cs_from: usize, cs_to: usize) -> bool {
    let expected = (u16::from(b[cs_from]) << 8) | u16::from(b[cs_to]);
    let calculated: u16 = b[from..=to].iter().map(|v| u16::from(*v)).sum();
    calculated.wrapping_add(expected) & 0xFFFF == 0
}

pub fn vaillant_vrt340f(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 128 {
        return Vec::new();
    }
    // Remove the stuffing zero after five consecutive ones.
    let mut bits = Vec::new();
    let mut ones = 0usize;
    for k in 0..row.bits {
        if row.get_bit(k) != 0 {
            bits.push(1);
            ones += 1;
        } else {
            if ones != 5 {
                bits.push(0);
            }
            ones = 0;
        }
    }
    let mut b = crate::decoders::ism::bitbuffer::BitRow::new();
    for bit in &bits {
        b.push_bit(*bit);
    }
    let bitcount = b.bits;
    let mut bytes = row_bytes(&b, bitcount.div_ceil(8));
    let reflect_len = ((bitcount.saturating_sub(1)) / 8).min(bytes.len());
    reflect_bytes(&mut bytes[..reflect_len]);

    if !((128..=131).contains(&bitcount) || (168..=171).contains(&bitcount)) {
        return Vec::new();
    }
    if bytes[0] != 0x00 || bytes[1] != 0x00 || bytes[2] != 0x7E {
        return Vec::new();
    }
    if (128..=131).contains(&bitcount) {
        if !vaillant_checksum(&bytes, 3, 11, 12, 13) {
            return Vec::new();
        }
        let id = (u16::from(bytes[3]) << 8) | u16::from(bytes[4]);
        let heating_mode = bytes[10] >> 7;
        let target = bytes[10] & 0x7F;
        let water = bytes[9] & 8 == 0;
        let battery_low = bytes[11] != 0;
        let heating = if heating_mode == 0 && target == 0 {
            "OFF"
        } else if heating_mode != 0 {
            "ON (2-point)"
        } else {
            "ON (analogue)"
        };
        return vec![make("Vaillant-VRT340f")
            .device(format!("{id:04X}"))
            .extra("heating", heating)
            .extra("heating_temp", target.to_string())
            .extra("water", if water { "ON" } else { "off" })
            .extra("battery", if battery_low { "low" } else { "ok" })
            .raw(&bytes)];
    }
    if !vaillant_checksum(&bytes, 3, 16, 17, 18) {
        return Vec::new();
    }
    let id = (u16::from(bytes[11]) << 8) | u16::from(bytes[12]);
    vec![make("Vaillant-VRT340f")
        .device(id.to_string())
        .raw(&bytes)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::ism::bitbuffer::BitRow;

    fn row(bytes: &[u8], bits: usize) -> BitRow {
        BitRow {
            bytes: bytes.to_vec(),
            bits,
        }
    }

    #[test]
    fn wt450_decodes_the_documented_frame() {
        let bb = BitBuffer {
            rows: vec![row(&[0xC1, 0x33, 0x83, 0xB3, 0x10], 36)],
        };
        let out = wt450(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "1");
        assert!((out[0].readings[0].value - 9.1875).abs() < 1e-9);
        assert_eq!(out[0].readings[1].value, 56.0);
    }

    #[test]
    fn klimalogg_checks_the_reflected_crc() {
        let mut b = [0x12, 0x34, 0x01, 0x23, 0x45, 0x80, 0x10, 0x56, 0x00];
        b[8] = crc8(0x31, 0, &b[..8]);
        let mut row = BitRow::new();
        row.push_bits(0xB42B, 16);
        for byte in b {
            row.push_bits(u32::from(reverse8(byte)), 8);
        }
        let bb = BitBuffer { rows: vec![row] };
        let out = klimalogg(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "1234");
        assert!((out[0].readings[0].value + 27.7).abs() < 1e-9);
        assert_eq!(out[0].readings[1].value, 69.0);
        assert!(out[0].extra.iter().any(|(k, v)| k == "battery" && v == "low"));
    }
}

// ---------------------------------------------------------------------------
// hideki.c — HIDEKI TS04 weather sensors (DMC with parity-stuffed bytes)
// ---------------------------------------------------------------------------
pub fn hideki_ts04(bb: &BitBuffer) -> Vec<Decoded> {
    const WIND_DIR: [u32; 16] = [0, 15, 13, 14, 9, 10, 12, 11, 1, 2, 4, 3, 8, 7, 5, 6];
    const APPROACH: [i32; 4] = [0, 1, -1, 2];

    for row in &bb.rows {
        let unstuffed = (row.bits + 4) / 9;
        let sensor = match unstuffed {
            14 => "wind",
            10 => "ts04",
            9 => "rain",
            8 => "temp",
            _ => continue,
        };
        let unstuffed = unstuffed - 1; // exclude sync
        if row.bits < 9 {
            continue;
        }
        let mut sync = get_bits(row, 0, 9) as u16;
        let mut startpos = None;
        for i in 0..4 {
            if sync == 0x0d {
                startpos = Some(9 - i);
                break;
            }
            sync >>= 1;
        }
        let Some(startpos) = startpos else {
            continue;
        };

        let mut inverted = row.clone();
        inverted.invert();
        let mut packet = vec![0u8; unstuffed];
        let mut parity_ok = true;
        for (i, out) in packet.iter_mut().enumerate() {
            let offset = startpos + i * 9;
            if offset + 9 > inverted.bits {
                parity_ok = false;
                break;
            }
            *out = get_byte(&inverted, offset);
            if inverted.get_bit(offset + 8) != parity8(*out) {
                parity_ok = false;
                break;
            }
        }
        if !parity_ok {
            continue;
        }
        if xor_bytes(&packet[..packet.len() - 1]) != 0 {
            continue;
        }
        if crc8(0x07, 0, &packet) != 0 {
            continue;
        }
        reflect_bytes(&mut packet);
        let pkt_len = (packet[1] >> 1) & 0x1F;
        if usize::from(pkt_len) + 2 != unstuffed {
            continue;
        }
        let channel = {
            let c = (packet[0] >> 5) & 0x0F;
            if c >= 5 {
                c - 1
            } else {
                c
            }
        };
        let rc = packet[0] & 0x0F;
        let mut temp = i32::from(packet[4] & 0x0F) * 100
            + i32::from((packet[3] & 0xF0) >> 4) * 10
            + i32::from(packet[3] & 0x0F);
        if (packet[4] >> 7) & 1 == 0 {
            temp = -temp;
        }
        let battery_ok = (packet[4] >> 6) & 1 != 0;
        let base = |model: &str| {
            make(model)
                .device(rc.to_string())
                .extra("channel", channel.to_string())
                .extra("battery", if battery_ok { "ok" } else { "low" })
                .extra("mic", "CRC")
        };
        match sensor {
            "ts04" => {
                let humidity =
                    ((packet[5] & 0xF0) >> 4) * 10 + (packet[5] & 0x0F);
                return vec![base("Hideki-TS04")
                    .reading(IsmQuantity::TempC, f64::from(temp) / 10.0)
                    .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                    .raw(&packet)];
            }
            "wind" => {
                let wind_dir = WIND_DIR[((packet[10] & 0xF0) >> 4) as usize] * 225;
                let wind_speed = u32::from(packet[8] & 0x0F) * 100
                    + u32::from(packet[7] >> 4) * 10
                    + u32::from(packet[7] & 0x0F);
                let gust = u32::from(packet[9] >> 4) * 100
                    + u32::from(packet[9] & 0x0F) * 10
                    + u32::from(packet[8] >> 4);
                let approach = APPROACH[((packet[10] >> 2) & 0x03) as usize];
                return vec![base("Hideki-Wind")
                    .reading(IsmQuantity::TempC, f64::from(temp) * 0.1)
                    .extra("wind_avg_mi_h", format!("{:.2}", f64::from(wind_speed) * 0.1))
                    .extra("wind_max_mi_h", format!("{:.2}", f64::from(gust) * 0.1))
                    .extra("wind_approach", approach.to_string())
                    .reading(IsmQuantity::WindDirDeg, f64::from(wind_dir) * 0.1)
                    .raw(&packet)];
            }
            "temp" => {
                return vec![base("Hideki-Temperature")
                    .reading(IsmQuantity::TempC, f64::from(temp) * 0.1)
                    .raw(&packet)];
            }
            "rain" => {
                let rain_units = (u16::from(packet[4]) << 8) | u16::from(packet[3]);
                let battery_ok = (packet[1] >> 6) & 1 != 0;
                return vec![base("Hideki-Rain")
                    .extra("battery", if battery_ok { "ok" } else { "low" })
                    .reading(IsmQuantity::RainMm, f64::from(rain_units) * 0.7)
                    .raw(&packet)];
            }
            _ => {}
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// oregon_scientific_v1.c — OSv1 temperature sensor (PWM_OSV1)
// ---------------------------------------------------------------------------
pub fn oregon_scientific_v1(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits != 32 {
            continue;
        }
        let mut nibble = [0u8; 8];
        let mut raw_cs = 0u32;
        for i in 0..4 {
            let byte = reverse8(get_byte(row, i * 8));
            nibble[i * 2] = byte & 0x0F;
            nibble[i * 2 + 1] = byte >> 4;
            if i < 3 {
                raw_cs += u32::from(nibble[i * 2]) + 16 * u32::from(nibble[i * 2 + 1]);
            }
        }
        if get_byte(row, 0) == 0xFF
            && get_byte(row, 8) == 0xFF
            && get_byte(row, 16) == 0xFF
            && get_byte(row, 24) == 0xFF
        {
            continue;
        }
        let checksum = u32::from(nibble[6]) + (u32::from(nibble[7]) << 4);
        let fold = (raw_cs & 0xFF) + (raw_cs >> 8);
        let alt = (if raw_cs > 0x180 { raw_cs + 1 } else { raw_cs }) & 0xFF;
        if checksum == 0 || (checksum != fold && checksum != alt) {
            continue;
        }
        let sid = nibble[0];
        let channel = ((nibble[1] >> 2) & 0x03) + 1;
        let mut temp = f64::from(nibble[2]) * 0.1
            + f64::from(nibble[3])
            + f64::from(nibble[4]) * 10.0;
        let battery = (nibble[5] >> 3) & 1;
        let sign = (nibble[5] >> 1) & 1;
        if sign != 0 {
            temp = -temp;
        }
        return vec![make("Oregon-v1")
            .device(sid.to_string())
            .extra("channel", channel.to_string())
            .extra("battery", if battery == 0 { "ok" } else { "low" })
            .reading(IsmQuantity::TempC, temp)
            .extra("mic", "CHECKSUM")
            .raw(&row_bytes(row, 4))];
    }
    Vec::new()
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                ..OokSpec::dmc(976.0, 1952.0, 18000.0)
            },
            wt450,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 50.0,
                ..OokSpec::dmc(250.0, 500.0, 4000.0)
            },
            fordremote,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::nrzs(26.0, 1000.0)
            },
            klimalogg,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 120.0,
                ..OokSpec::dmc(486.0, 972.0, 2100.0)
            },
            norgo,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 300.0,
                sync_us: 4000.0,
                ..OokSpec::dmc(500.0, 1000.0, 2000.0)
            },
            funkbus,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 120.0,
                ..OokSpec::dmc(836.0, 1648.0, 4000.0)
            },
            vaillant_vrt340f,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 240.0,
                ..OokSpec::dmc(520.0, 1040.0, 4000.0)
            },
            hideki_ts04,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::osv1(1465.0, 0.0, 14000.0)
            },
            oregon_scientific_v1,
        ),
    ]
}
