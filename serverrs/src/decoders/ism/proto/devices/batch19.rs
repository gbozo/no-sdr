//! Batch 19 of the native rtl_433 device port: the second group of TPMS
//! sensors.
//!
//! Each function follows the corresponding `src/devices/tpms_*.c` callback
//! closely; the section comments name the upstream file. Every device here is
//! either `OOK_PULSE_PCM`, `OOK_PULSE_MANCHESTER_ZEROBIT`, `FSK_PULSE_PCM` or
//! `FSK_PULSE_MANCHESTER_ZEROBIT`, all of which the native slicers implement,
//! so the Manchester and differential-Manchester line coding is applied in the
//! callbacks exactly as upstream does.
//!
//! `SKIPPED: none`.
//!
//! Notes on the ported helpers:
//!
//! * [`manchester_decode_strict`] is rtl_433's `bitbuffer_manchester_decode`: a
//!   pair of equal chips ends the frame. (The shared
//!   [`crate::decoders::ism::bitbuffer::manchester_decode`] keeps going across a
//!   violation to preserve bit positions, which is not what upstream does.)
//! * [`differential_manchester`] is a copy of the helper in `batch10`, which is
//!   itself a port of `bitbuffer_differential_manchester_decode` including the
//!   returned `ipos` used by the PMV-107J length check.
//! * [`crc7`] is rtl_433's `crc7` from `bit_util.c`; `support.rs` only wraps
//!   the CRC-8/CRC-16 routines.
//!
//! Upstream leaves `.tolerance` unset for all thirteen devices, so the entries
//! do too; the native Manchester-zerobit slicer then falls back to its built-in
//! 25 % of `short_width` window, exactly like `pulse_slicer_manchester_zerobit`
//! does with a zero tolerance.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

const PSI_TO_KPA: f64 = 6.894_757;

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

/// `bitbuffer_search` restricted to one row, starting at `start`.
fn find_from(row: &BitRow, start: usize, pattern: &[u8], pattern_bits: usize) -> Option<usize> {
    if pattern_bits == 0 || row.bits < pattern_bits {
        return None;
    }
    let last = row.bits - pattern_bits;
    let mut at = start;
    while at <= last {
        if row.pattern_at(pattern, pattern_bits, at) {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// rtl_433's `bitbuffer_manchester_decode`: `10` is a zero and `01` is a one,
/// and a pair of equal chips ends the frame.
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

/// rtl_433's `bitbuffer_differential_manchester_decode`.
///
/// Returns the decoded bits and the position `ipos` the C routine returns; the
/// PMV-107J callback uses that position as a length check.
fn differential_manchester(row: &BitRow, start: usize, max_bits: usize) -> (BitRow, usize) {
    let mut out = BitRow::new();
    let len = if max_bits > 0 && row.bits > start + max_bits * 2 {
        start + max_bits * 2
    } else {
        row.bits
    };
    let mut ipos = start;
    let mut bit2 = 0u8;

    // The first long pulse determines the clock; skip a short pulse if needed.
    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        bit2 = row.get_bit(ipos);
        ipos += 1;
        let bit3 = row.get_bit(ipos);
        if bit1 != bit2 {
            if bit2 != bit3 {
                out.push_bit(0);
            } else {
                bit2 = bit1;
                ipos -= 1;
                break;
            }
        } else {
            bit2 = 1 - bit1;
            ipos -= 2;
            break;
        }
    }

    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        if bit1 == bit2 {
            break; // clock missing, abort
        }
        bit2 = row.get_bit(ipos);
        ipos += 1;
        out.push_bit(if bit1 == bit2 { 1 } else { 0 });
    }

    (out, ipos)
}

/// rtl_433's `crc7` from `bit_util.c`: a seven-bit, MSB-first CRC whose
/// remainder is kept one bit to the left of the returned value.
fn crc7(data: &[u8], poly: u8, init: u8) -> u8 {
    let mut remainder = init << 1;
    let poly = poly << 1;
    for &b in data {
        remainder ^= b;
        for _ in 0..8 {
            remainder = if remainder & 0x80 != 0 {
                (remainder << 1) ^ poly
            } else {
                remainder << 1
            };
        }
    }
    (remainder >> 1) & 0x7f
}

// ---------------------------------------------------------------------------
// tpms_jansite_ty468.c — Jansite TY-468-eu2 / KKMOON TPMS
// ---------------------------------------------------------------------------
pub fn tpms_jansite_ty468(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let len = row.bits;

    let Some(pos) = find_from(row, 0, &[0xaa, 0xaa, 0xaa], 24) else {
        return Vec::new();
    };
    if len - pos < 160 {
        return Vec::new();
    }

    let mut packet = manchester_decode_strict(row, pos + 32, 64);
    packet.invert();
    if packet.bits < 64 {
        return Vec::new();
    }
    let b = row_bytes(&packet, 8);

    if b[7] != b[0] {
        return Vec::new();
    }
    if (b[0] & 0x0f) != (b[1] & 0x0f) {
        return Vec::new();
    }

    let checksum = (u16::from(b[3]) + u16::from(b[4])) & 0xff;
    let (temp_offset, pressure_offset) = match checksum {
        0xfb => (224i32, 273i32),
        0x64 => (153, 201),
        _ => return Vec::new(),
    };

    let raw_temp = (u16::from(b[2]) + u16::from(b[5])) & 0xff;
    let raw_pressure = (u16::from(b[5]) + u16::from(b[6])) & 0xff;
    let temperature_c = f64::from(temp_offset) - f64::from(raw_temp);
    let pressure_kpa = f64::from(pressure_offset - i32::from(raw_pressure)) * 2.5;

    let code = hex_compact(&b[..7]);

    vec![make("Jansite-TY468")
        .device(code.clone())
        .reading(IsmQuantity::TempC, temperature_c)
        .reading(IsmQuantity::PressureKpa, pressure_kpa)
        .extra("code", code)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_jansite_ty588.c — Jansite TY588-EU2
// ---------------------------------------------------------------------------
fn ty588_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let packet = manchester_decode_strict(row, bitpos + 44, 64);
    if packet.bits < 64 {
        return None;
    }
    let b = row_bytes(&packet, 8);

    if b[7] != b[0] {
        return None;
    }
    if ((u16::from(b[3]) + u16::from(b[4])) & 0xff) != 0x30 || (b[0] & 0x0f) != (b[1] & 0x0f) {
        return None;
    }

    let raw_temp = (u16::from(b[2]) + u16::from(b[5])) & 0xff;
    let raw_pressure = (u16::from(b[5]) + u16::from(b[6])) & 0xff;
    let temperature = i32::from(raw_temp) - 139;
    let pressure_raw = i32::from(raw_pressure) - 90;

    if pressure_raw < 0 || temperature < -40 || temperature > 120 {
        return None;
    }

    let code = hex_compact(&b[..7]);

    Some(
        make("Jansite-TY588")
            .device(code.clone())
            .reading(IsmQuantity::PressureKpa, f64::from(pressure_raw) * 2.5)
            .reading(IsmQuantity::TempC, f64::from(temperature))
            .extra("code", code)
            .extra("mic", "CHECKSUM")
            .raw(&b),
    )
}

pub fn tpms_jansite_ty588(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut pos = 0usize;
    // Preamble is 44 raw bits ("99aa5a6a9aa"), searched by the first 24.
    while let Some(bitpos) = find_from(row, pos, &[0x99, 0xaa, 0x5a], 24) {
        if bitpos + 172 > row.bits {
            break;
        }
        if let Some(d) = ty588_decode(row, bitpos) {
            out.push(d);
        }
        pos = bitpos + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_jeep.c — Jeep (Continental?) TPMS, same wire format as Citroen
// ---------------------------------------------------------------------------
fn jeep_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let packet = manchester_decode_strict(row, bitpos, 88);
    if packet.bits < 80 {
        return None;
    }
    let b = row_bytes(&packet, 10);

    if b[6] == 0 || b[7] == 0 {
        return None;
    }
    if xor_bytes(&b[1..10]) != 0 {
        return None;
    }

    let state = b[0];
    let id = (u32::from(b[1]) << 24)
        | (u32::from(b[2]) << 16)
        | (u32::from(b[3]) << 8)
        | u32::from(b[4]);
    let flags = b[5] >> 4;
    let repeat = b[5] & 0x0f;
    let pressure_kpa = f64::from(b[6]) * 2.728;
    let temperature_c = f64::from(b[7]) - 50.0;
    let maybe_battery = b[8];

    Some(
        make("Jeep")
            .device(format!("{id:08x}"))
            .extra("state", format!("{state:02x}"))
            .extra("flags", flags.to_string())
            .extra("repeat", repeat.to_string())
            .reading(IsmQuantity::PressureKpa, pressure_kpa)
            .reading(IsmQuantity::TempC, temperature_c)
            .extra("maybe_battery", maybe_battery.to_string())
            .extra("mic", "CHECKSUM")
            .raw(&b),
    )
}

pub fn tpms_jeep(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(orig) = bb.rows.first() else {
        return Vec::new();
    };
    // full preamble is 55 55 55 56 (inverted: aa aa aa a9)
    let mut row = orig.clone();
    row.invert();

    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(bitpos) = find_from(&row, pos, &[0xaa, 0xa9], 16) {
        if bitpos + 178 > row.bits {
            break;
        }
        if let Some(d) = jeep_decode(&row, bitpos + 16) {
            out.push(d);
        }
        pos = bitpos + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_mercedes_benz.c — Mercedes Benz Sprinter 4500 TPMS
// ---------------------------------------------------------------------------
pub fn tpms_mercedes_benz(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let len = row.bits;

    // 12 bit preamble, 0x002
    let Some(pos) = find_from(row, 0, &[0x00, 0x20], 12) else {
        return Vec::new();
    };
    if pos >= len {
        return Vec::new();
    }
    if len < 80 {
        return Vec::new();
    }

    let b = get_bytes(row, pos + 12, 10);

    if crc8(0x2f, 0xaa, &b) != 0 {
        return Vec::new();
    }
    if b[0] != 0x83 && b[0] != 0xa3 {
        return Vec::new();
    }

    let id = format!("{:02x}{:02x}{:02x}{:02x}", b[1], b[2], b[3], b[4]);
    let pressure_psi = f64::from(b[5]) / 2.75;
    let temperature_c = i32::from(b[6]) - 51;
    let counter = b[7] & 0x1f;
    let flags1 = b[7] >> 5;
    let flags2 = b[8];

    vec![make("MercedesBenz-Sprinter")
        .device(id)
        .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
        .extra("pressure_PSI", format!("{pressure_psi:.1}"))
        .reading(IsmQuantity::TempC, f64::from(temperature_c))
        .extra("counter", counter.to_string())
        .extra("flags1", format!("{flags1:03b}"))
        .extra("flags2", flags2.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_pmv107j.c — Pacific PMV-107J (Toyota) TPMS
// ---------------------------------------------------------------------------
fn pmv107j_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let (packet, start_pos) = differential_manchester(row, bitpos, 70);
    if start_pos.saturating_sub(bitpos) < 67 * 2 {
        return None;
    }

    // Realign the buffer, prepending 6 bits of 0.
    let mut b = [0u8; 9];
    b[0] = row_bytes(&packet, 1)[0] >> 6;
    let tail = get_bytes(&packet, 2, 8);
    b[1..9].copy_from_slice(&tail);

    if crc8(0x13, 0x00, &b[..8]) != b[8] {
        return None;
    }

    let id = (u32::from(b[0]) << 26)
        | (u32::from(b[1]) << 18)
        | (u32::from(b[2]) << 10)
        | (u32::from(b[3]) << 2)
        | u32::from(b[4] >> 6);
    let status = b[4] & 0x3f;
    let battery_low = (b[4] & 0x20) >> 5;
    let counter = (b[4] & 0x18) >> 3;
    let rapid_change = (b[4] & 0x02) >> 1;
    let failed = b[4] & 0x01;
    let pressure1 = b[5];
    let pressure2 = b[6] ^ 0xff;
    let temp = b[7];

    if pressure1 != pressure2 {
        return None;
    }

    let pressure_kpa = (f64::from(pressure1) - 40.0) * 2.48;
    let temperature_c = f64::from(temp) - 40.0;

    Some(
        make("PMV-107J")
            .device(format!("{id:08x}"))
            .extra("status", status.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .extra("counter", counter.to_string())
            .extra("rapid_change", rapid_change.to_string())
            .extra("failed", if failed != 0 { "FAIL" } else { "OK" })
            .reading(IsmQuantity::PressureKpa, pressure_kpa)
            .reading(IsmQuantity::TempC, temperature_c)
            .extra("mic", "CRC")
            .raw(&b),
    )
}

pub fn tpms_pmv107j(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut pos = 0usize;
    // full preamble is (7 bits) 11111 10
    while let Some(bitpos) = find_from(row, pos, &[0xf8], 6) {
        if bitpos + 67 * 2 > row.bits {
            break;
        }
        if let Some(d) = pmv107j_decode(row, bitpos + 6) {
            out.push(d);
        }
        pos = bitpos + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_renault_0435r.c — Renault 0435R TPMS
// ---------------------------------------------------------------------------
fn renault_0435r_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let packet = manchester_decode_strict(row, bitpos, 160);
    if packet.bits < 72 {
        return None;
    }
    let b = row_bytes(&packet, 9);

    // check checksum (checksum8 xor)
    if xor_bytes(&b) != 0 {
        return None;
    }

    let tick = b[8] & 0x7f;
    let has_tick = b[8] >> 7;

    if b[8] != 0 && (has_tick == 0 || tick > 30) {
        return None;
    }

    let flags = b[3];
    let pressure_raw = b[4];
    let pressure_kpa = f64::from(pressure_raw) / 0.75;
    let temp_c = i32::from(b[5]) - 50;
    let rad_acc = i32::from(b[6]) * 5;

    Some(
        make("Renault-0435R")
            .device(format!("{:02x}{:02x}{:02x}", b[0], b[1], b[2]))
            .extra("flags", format!("{flags:02x}"))
            .reading(IsmQuantity::PressureKpa, pressure_kpa)
            .reading(IsmQuantity::TempC, f64::from(temp_c))
            .extra("centrifugal_acc", rad_acc.to_string())
            .extra("mic", "CHECKSUM")
            .extra("has_tick", has_tick.to_string())
            .extra(
                "tick",
                (i32::from(tick) - 0x80 * (1 - i32::from(has_tick))).to_string(),
            )
            .raw(&b),
    )
}

pub fn tpms_renault_0435r(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for orig in &bb.rows {
        // full preamble is 55 55 55 56 (inverted: aa aa aa a9)
        let mut row = orig.clone();
        row.invert();

        let mut pos = 0usize;
        while let Some(bitpos) = find_from(&row, pos, &[0xaa, 0xa9], 16) {
            if bitpos + 160 > row.bits {
                break;
            }
            if let Some(d) = renault_0435r_decode(&row, bitpos + 16) {
                out.push(d);
            }
            pos = bitpos + 15;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_schrader_motorcycle.c — Schrader Motorcycle TPMS sensor
// ---------------------------------------------------------------------------
pub fn tpms_schrader_motorcycle(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let len = row.bits;

    // preamble of 13 bits
    let Some(pos) = find_from(row, 0, &[0x7f, 0xf8], 13) else {
        return Vec::new();
    };
    if pos >= len {
        return Vec::new();
    }

    let pos = pos + 13;
    if len - pos < 56 {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 7);

    if crc8(0x07, 0xe0, &b) != 0 {
        return Vec::new();
    }

    let id = (u32::from(b[0] & 0x03) << 22)
        | (u32::from(b[1]) << 14)
        | (u32::from(b[2]) << 6)
        | u32::from(b[3] >> 2);
    let pressure_raw = (u16::from(b[3] & 0x03) << 8) | u16::from(b[4]);
    let pressure_kpa = f64::from(pressure_raw) * 0.5;
    let temperature_c = f64::from(b[5]) - 50.0;

    vec![make("Schrader-Motorcycle")
        .device(id.to_string())
        .reading(IsmQuantity::PressureKpa, pressure_kpa)
        .reading(IsmQuantity::TempC, temperature_c)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_sefis_m3.c — Sefis M3 / Careud / Sykik SRTP300 TPMS
// ---------------------------------------------------------------------------
const SEFIS_M3_SYNC_BITS: usize = 32;
const SEFIS_M3_PAYLOAD_BITS: usize = 9 * 8;
const SEFIS_M3_FRAME_BITS: usize = SEFIS_M3_SYNC_BITS + SEFIS_M3_PAYLOAD_BITS * 2;

pub fn tpms_sefis_m3(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let len = row.bits;

    // Raw (pre-Manchester) sync word, decodes to 0x5a9d once XORed with 0xff.
    let Some(pos) = find_from(row, 0, &[0x66, 0x99, 0x96, 0xa6], SEFIS_M3_SYNC_BITS) else {
        return Vec::new();
    };
    if pos + SEFIS_M3_FRAME_BITS > len {
        return Vec::new();
    }

    let packet = manchester_decode_strict(row, pos + SEFIS_M3_SYNC_BITS, SEFIS_M3_PAYLOAD_BITS);
    if packet.bits < SEFIS_M3_PAYLOAD_BITS {
        return Vec::new();
    }

    let raw = row_bytes(&packet, 9);
    let mut b = [0u8; 9];
    for (dst, src) in b.iter_mut().zip(raw.iter()) {
        *dst = src ^ 0xff;
    }

    let crc = crc16(0x1021, 0x0000, &b[..7]);
    let crc_recv = (u16::from(b[7]) << 8) | u16::from(b[8]);
    if crc != crc_recv {
        return Vec::new();
    }

    let pressure_page = match b[4] >> 5 {
        7 => Some(0i32),
        4 => Some(1),
        5 => Some(2),
        2 => Some(3),
        _ => None,
    };
    let mut pressure_kpa = 0.0f64;
    if let Some(page) = pressure_page {
        let code = (page << 13) | (i32::from(b[4] & 0x1f) << 8) | i32::from(b[5]);
        pressure_kpa = f64::from(code - 0x0e00) / 102.4;
        if pressure_kpa < 0.0 {
            pressure_kpa = 0.0;
        }
    }

    let temp_code = (u16::from(b[2]) + u16::from(b[5])) & 0xff;
    let temperature_c = 14 + i32::from(temp_code & 0x0f);

    let code = hex_compact(&b[..7]);

    let mut d = make("Sefis-M3")
        .device(code.clone())
        .reading(IsmQuantity::TempC, f64::from(temperature_c))
        .extra("code", code)
        .extra("mic", "CRC")
        .raw(&b);
    if pressure_page.is_some() {
        d = d.reading(IsmQuantity::PressureKpa, pressure_kpa);
    }
    vec![d]
}

// ---------------------------------------------------------------------------
// tpms_smartire.c — SmarTire TPMS, Aston Martin/Vantage DB9 protocol
// ---------------------------------------------------------------------------
pub fn tpms_smartire(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let len = row.bits;
    let len_msg = 6usize;

    let Some(pos) = find_from(row, 0, &[0x32, 0xb4], 16) else {
        return Vec::new();
    };
    if pos >= len {
        return Vec::new();
    }

    let (packet, _) = differential_manchester(row, pos + 16, len_msg * 8);
    // always missing last bit
    if packet.bits < (len_msg * 8) - 1 {
        return Vec::new();
    }
    let b = row_bytes(&packet, len_msg);

    if crc7(&b, 0x45, 0x6f) != 0 {
        return Vec::new();
    }

    let id = (u32::from(b[1] & 0x3f) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let msg_type = (b[1] & 0xc0) >> 6;
    let value = i32::from(b[0]) - 40;

    let mut d = make("SmarTire-AM").device(id.to_string());
    match msg_type {
        0 => d = d.reading(IsmQuantity::PressureKpa, f64::from(value) * 2.5),
        1 => d = d.reading(IsmQuantity::TempC, f64::from(value)),
        _ => return Vec::new(),
    }

    let inflate = (b[4] & 0x80) >> 7;
    let flags = b[4] & 0x7f;

    if inflate == 1 {
        d = d.extra("inflate", "1");
    }
    vec![d
        .extra("flags", format!("{flags:07b}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_truck.c — Unbranded SolarTPMS for trucks
// ---------------------------------------------------------------------------
fn truck_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let packet = manchester_decode_strict(row, bitpos, 76);
    if packet.bits < 76 {
        return None;
    }

    let b = get_bytes(&packet, 4, 9);

    // reject all-zero data, the XOR checksum can't catch it
    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return None;
    }

    if xor_bytes(&b) != 0 {
        return None;
    }

    let id = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);
    let wheel = b[4];
    let flags = b[5] >> 4;
    let pressure = ((u16::from(b[5] & 0x0f)) << 8) | u16::from(b[6]);
    let temperature = b[7];
    let pressure_alert = (flags & 0x4) == 0x4;
    let battery_ok = (flags & 0x3) == 0x3;

    Some(
        make("Truck")
            .device(format!("{id:08x}"))
            .extra("wheel", wheel.to_string())
            .reading(IsmQuantity::PressureKpa, f64::from(pressure))
            .reading(IsmQuantity::TempC, f64::from(temperature))
            .extra("pressure_alert", bool_int(pressure_alert))
            .extra("battery_ok", bool_int(battery_ok))
            .extra("flags", format!("{flags:x}"))
            .extra("mic", "CHECKSUM")
            .raw(&b),
    )
}

pub fn tpms_truck(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(orig) = bb.rows.first() else {
        return Vec::new();
    };
    // preamble, after invert
    let mut row = orig.clone();
    row.invert();

    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(bitpos) = find_from(&row, pos, &[0xaa, 0xaa, 0xa9], 24) {
        if bitpos + 160 > row.bits {
            break;
        }
        if let Some(d) = truck_decode(&row, bitpos + 24) {
            out.push(d);
        }
        pos = bitpos + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_trw.c — TRW TPMS, OOK and FSK variants of one wire format
// ---------------------------------------------------------------------------
fn trw_decode(bb: &BitBuffer, fsk: bool) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let msg_len = row.bits;

    if msg_len > 98 {
        return Vec::new();
    }

    let preamble: &[u8] = if fsk { &[0x7f, 0xff] } else { &[0x00, 0x01] };
    let Some(found) = find_from(row, 0, preamble, 16) else {
        return Vec::new();
    };
    if found >= msg_len {
        return Vec::new();
    }
    if found + 8 * 11 > msg_len {
        return Vec::new();
    }

    let pos = found + 16;
    if msg_len < pos + 81 {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 11);

    if crc8(0x07, 0x00, &b[..10]) != 0 {
        return Vec::new();
    }

    let mode = b[0];
    let id = (u32::from(b[1]) << 24)
        | (u32::from(b[2]) << 16)
        | (u32::from(b[3]) << 8)
        | u32::from(b[4]);
    let flags = (b[5] & 0xf0) >> 4;
    let seq_num = b[5] & 0x0f;
    let pressure_psi = f64::from(b[6]) * 0.4;
    let temperature_c = i32::from(b[7]) - 50;
    let motion_flags = b[8];
    let oem_model = (b[10] & 0xf0) >> 4;

    let mut d = make("TRW")
        .device(format!("{id:08x}"))
        .extra("mode", format!("{mode:02x}"))
        .extra("flags", format!("{flags:01x}"))
        .extra("seq_num", seq_num.to_string())
        .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
        .extra("pressure_PSI", format!("{pressure_psi:.1}"))
        .reading(IsmQuantity::TempC, f64::from(temperature_c))
        .extra("motion_flags", format!("{motion_flags:02x}"))
        .extra(
            "motion_status",
            if motion_flags == 0x0e {
                "Parked"
            } else {
                "Moving"
            },
        )
        .extra("mic", "CRC")
        .raw(&b);

    if flags == 0x6 || flags == 0x9 {
        d = d.extra("alert", "Pressure increase/decrease !");
    }
    match oem_model {
        0x4 => d = d.extra("oem_model", "OEM"),
        0x0 => d = d.extra("oem_model", "Clone"),
        _ => {}
    }

    vec![d]
}

pub fn tpms_trw_ook(bb: &BitBuffer) -> Vec<Decoded> {
    trw_decode(bb, false)
}

pub fn tpms_trw_fsk(bb: &BitBuffer) -> Vec<Decoded> {
    trw_decode(bb, true)
}

// ---------------------------------------------------------------------------
// tpms_tyreguard400.c — TyreGuard 400 TPMS from Davies Craig
// ---------------------------------------------------------------------------
const TPMS_TYREGUARD400_MESSAGE_BITLEN: usize = 88;

fn tyreguard400_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let raw = row.extract(bitpos, TPMS_TYREGUARD400_MESSAGE_BITLEN);
    let mut b = [0u8; 11];
    b.copy_from_slice(&raw[..11]);

    // CRC poly 0x31, start value 0xdd, final 0x00, over the first 88 bits.
    if crc8(0x31, 0xdd, &b) != 0 {
        return None;
    }

    let flags = b[9];
    let peering_request = flags & 0x03;
    let ack_leaking = flags & 0x08;
    let leaking = flags & 0x03;

    let id = (u32::from(b[3] & 0x0f) << 24)
        | (u32::from(b[4]) << 16)
        | (u32::from(b[5]) << 8)
        | u32::from(b[6]);
    let pressure_kpa = u16::from(b[7]) | (u16::from(flags & 0x70) << 4);
    let temp_c = i32::from(b[8]) - 40;

    Some(
        make("TyreGuard400")
            .device(format!("{id:07x}"))
            .reading(IsmQuantity::PressureKpa, f64::from(pressure_kpa))
            .reading(IsmQuantity::TempC, f64::from(temp_c))
            .extra("peering_request", peering_request.to_string())
            .extra("leaking", leaking.to_string())
            .extra("ack_leaking", ack_leaking.to_string())
            .extra("mic", "CRC")
            .raw(&b),
    )
}

pub fn tpms_tyreguard400(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for row in &bb.rows {
        if row.bits < TPMS_TYREGUARD400_MESSAGE_BITLEN {
            continue;
        }

        // needs to shift sync to align bytes 28 bits useful
        let sync = [0xfd, 0x5f, 0xd5, 0xf0];
        let mut pos = 0usize;
        while let Some(bitpos) = find_from(row, pos, &sync, 28) {
            if bitpos + TPMS_TYREGUARD400_MESSAGE_BITLEN > row.bits {
                break;
            }
            if let Some(d) = tyreguard400_decode(row, bitpos) {
                out.push(d);
            }
            pos = bitpos + TPMS_TYREGUARD400_MESSAGE_BITLEN;
        }
    }
    out
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // tpms_jansite_ty468.c: OOK_PULSE_PCM
        Protocol::ook(RTL433, OokSpec::pcm(50.0, 0.0, 200.0), tpms_jansite_ty468),
        // tpms_jansite_ty588.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(51.0, 0.0, 5000.0), tpms_jansite_ty588),
        // tpms_jeep.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(52.0, 0.0, 150.0), tpms_jeep),
        // tpms_mercedes_benz.c: FSK_PULSE_MANCHESTER_ZEROBIT
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                long_us: 25.0,
                ..OokSpec::manchester(25.0, 2000.0)
            },
            tpms_mercedes_benz,
        ),
        // tpms_pmv107j.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(100.0, 0.0, 250.0), tpms_pmv107j),
        // tpms_renault_0435r.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(52.0, 0.0, 150.0), tpms_renault_0435r),
        // tpms_schrader_motorcycle.c: OOK_PULSE_MANCHESTER_ZEROBIT
        Protocol::ook(
            RTL433,
            OokSpec {
                long_us: 122.0,
                ..OokSpec::manchester(122.0, 375.0)
            },
            tpms_schrader_motorcycle,
        ),
        // tpms_sefis_m3.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(52.0, 0.0, 5000.0), tpms_sefis_m3),
        // tpms_smartire.c: OOK_PULSE_PCM
        Protocol::ook(RTL433, OokSpec::pcm(167.0, 0.0, 1000.0), tpms_smartire),
        // tpms_truck.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(52.0, 0.0, 150.0), tpms_truck),
        // tpms_trw.c: OOK_PULSE_MANCHESTER_ZEROBIT
        Protocol::ook(
            RTL433,
            OokSpec {
                long_us: 52.0,
                ..OokSpec::manchester(52.0, 150.0)
            },
            tpms_trw_ook,
        ),
        // tpms_trw.c: FSK_PULSE_MANCHESTER_ZEROBIT
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                long_us: 52.0,
                ..OokSpec::manchester(52.0, 150.0)
            },
            tpms_trw_fsk,
        ),
        // tpms_tyreguard400.c: OOK_PULSE_MANCHESTER_ZEROBIT
        Protocol::ook(
            RTL433,
            OokSpec {
                long_us: 100.0,
                gap_limit_us: 0.0,
                ..OokSpec::manchester(100.0, 500.0)
            },
            tpms_tyreguard400,
        ),
    ]
}
