#![allow(unused_assignments, unused_variables)]

//! Batch 26 of the native rtl_433 device port.
//!
//! This group covers the `ced7000` … `srsmith_pool_srs_2c_tx` FSK decoders of
//! the upstream device list. Every entry is `FSK_PULSE_PCM`, so each function
//! follows the corresponding `src/devices/*.c` callback on the pulse-sliced
//! `BitBuffer`; the section comments name the upstream file.
//!
//! Disabled upstream devices (`ced7000`, `quinetic`) are ported too, since the
//! registry does not model the flag. Nothing in this batch uses an unsupported
//! modulation.

use std::sync::atomic::{AtomicU32, Ordering};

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
    if pattern_bits == 0 || row.bits < pattern_bits || from > row.bits - pattern_bits {
        return None;
    }
    (from..=row.bits - pattern_bits).find(|&at| row.pattern_at(pattern, pattern_bits, at))
}

/// rtl_433's `reflect4`: reverse the four low bits of a byte.
fn reflect4(x: u8) -> u8 {
    let mut x = (x & 0xCC) >> 2 | (x & 0x33) << 2;
    x = (x & 0xAA) >> 1 | (x & 0x55) << 1;
    x
}

/// rtl_433's `reflect_nibbles`: reverse the bits inside each low nibble.
fn reflect_nibbles(message: &mut [u8]) {
    for b in message {
        *b = reflect4(*b);
    }
}

/// rtl_433's `bitbuffer_manchester_decode`, returning the source position too.
fn manchester_strict(row: &BitRow, start: usize, max_bits: usize) -> (BitRow, usize) {
    let mut out = BitRow::new();
    let mut len = row.bits;
    if max_bits > 0 && len > start + max_bits * 2 {
        len = start + max_bits * 2;
    }
    let mut ipos = start;
    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        let bit2 = row.get_bit(ipos);
        ipos += 1;
        if bit1 == bit2 {
            break;
        }
        out.push_bit(bit2);
    }
    (out, ipos)
}

/// rtl_433's `bitbuffer_differential_manchester_decode`.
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
    loop {
        if ipos >= len {
            return (out, ipos);
        }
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

// ---------------------------------------------------------------------------
// ced7000.c — CED7000 Shot Timer (also CED8000)
// ---------------------------------------------------------------------------
pub fn ced7000(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 3] = [0xaa, 0x4d, 0x5e];
    const NUM_BITS_DATA: usize = 169;
    const NUM_BITS_TOTAL: usize = 201;

    let Some(row) = repeated_row(bb, 2, 6 * 16 + 3 * 8) else {
        return Vec::new();
    };

    let Some(sync_pos) = row.find_pattern(&SYNC, 24) else {
        return Vec::new();
    };
    let bitpos = sync_pos + 24;
    if bitpos >= row.bits {
        return Vec::new();
    }

    // The payload is transmitted inverted, then Manchester coded.
    let mut inverted = row.clone();
    inverted.invert();

    let (decoded, ipos) = manchester_strict(&inverted, bitpos, NUM_BITS_DATA);
    if ipos != NUM_BITS_TOTAL + 1 {
        return Vec::new();
    }

    let mut b = decoded.bytes.clone();
    if b.len() < 8 {
        return Vec::new();
    }
    reflect_nibbles(&mut b);

    let id = u32::from(b[1] & 0x0F) * 1000
        + u32::from(b[1] >> 4) * 100
        + u32::from(b[0] & 0x0F) * 10
        + u32::from(b[0] >> 4);
    let count = u32::from(b[2] & 0x0F) * 10 + u32::from(b[2] >> 4);
    let final_time = f64::from(b[5] >> 4) * 100.0
        + f64::from(b[4] & 0x0F) * 10.0
        + f64::from(b[4] >> 4)
        + f64::from(b[3] & 0x0F) * 0.1
        + f64::from(b[3] >> 4) * 0.01;
    let split_time = f64::from(b[7] & 0x0F) * 100.0
        + f64::from(b[7] >> 4) * 10.0
        + f64::from(b[6] & 0x0F)
        + f64::from(b[6] >> 4) * 0.1
        + f64::from(b[5] & 0x0F) * 0.01;

    vec![make("CED7000")
        .device(format!("{id:04}"))
        .extra("count", count.to_string())
        .extra("final", format!("{final_time:.2} s"))
        .extra("split", format!("{split_time:.2} s"))
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// chamberlain_cwpirc.c — Chamberlain CWPIRC PIR sensor
// ---------------------------------------------------------------------------
fn cwpirc_invert(v: u8) -> Option<(u8, u8, u8)> {
    match v {
        0x00 => Some((1, 1, 0)),
        0x01 => Some((0, 1, 0)),
        0x02 => Some((0, 0, 1)),
        0x04 => Some((1, 1, 1)),
        0x05 | 0x0a => Some((1, 0, 1)),
        0x06 => Some((0, 1, 1)),
        0x08 => Some((1, 0, 0)),
        0x09 => Some((0, 0, 0)),
        _ => None,
    }
}

fn cwpirc_order(v: u8) -> Option<(usize, usize, usize)> {
    match v {
        0x06 | 0x09 => Some((2, 1, 0)),
        0x08 | 0x04 => Some((1, 2, 0)),
        0x01 => Some((2, 0, 1)),
        0x00 => Some((0, 2, 1)),
        0x05 => Some((1, 0, 2)),
        0x02 | 0x0a => Some((0, 1, 2)),
        _ => None,
    }
}

/// One 40-bit message half of the Security+ 2.0 joint-message permutation.
fn cwpirc_half_decode(h: &[u8]) -> Option<([u8; 9], u32)> {
    let h40 = (u64::from(h[0]) << 32)
        | (u64::from(h[1]) << 24)
        | (u64::from(h[2]) << 16)
        | (u64::from(h[3]) << 8)
        | u64::from(h[4]);

    let order_invert = ((h40 >> 30) & 0xff) as u8;
    let order = order_invert >> 4;
    let invert = order_invert & 0x0f;
    let mut x = (h40 & 0x3fff_ffff) as u32;

    let mut p = [0u32; 3];
    for i in 0..10 {
        p[2] ^= (x & 1) << i;
        x >>= 1;
        p[1] ^= (x & 1) << i;
        x >>= 1;
        p[0] ^= (x & 1) << i;
        x >>= 1;
    }

    let (inv0, inv1, inv2) = cwpirc_invert(invert)?;
    if inv0 != 0 {
        p[0] = (!p[0]) & 0x3ff;
    }
    if inv1 != 0 {
        p[1] = (!p[1]) & 0x3ff;
    }
    if inv2 != 0 {
        p[2] = (!p[2]) & 0x3ff;
    }

    let (o0, o1, o2) = cwpirc_order(order)?;
    let vals = p;
    let p0 = vals[o0];
    let p1 = vals[o1];
    let p2 = vals[o2];

    let mut roll = [0u8; 9];
    for i in 0..4 {
        roll[i] = (order_invert >> (6 - 2 * i)) & 0x03;
        if roll[i] == 3 {
            return None;
        }
    }
    for i in 0..5 {
        roll[4 + i] = ((p2 >> (8 - 2 * i)) & 0x03) as u8;
        if roll[4 + i] == 3 {
            return None;
        }
    }

    Some((roll, (p0 << 10) | p1))
}

pub fn chamberlain_cwpirc(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0x55, 0x2d, 0xd4];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let bits = row.bits;
    if bits < 136 {
        return Vec::new();
    }

    let Some(search_pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };

    let mut frame = Vec::new();
    for shift in 0..=4usize {
        let pos = search_pos + 24 + shift;
        if pos + 14 * 8 > bits {
            break;
        }
        let b = get_bytes(row, pos, 14);
        if b[0] != 0 || b[6] != 1 {
            continue;
        }
        if crc16(0x1021, 0x0000, &b) != 0 {
            continue;
        }
        frame = b;
        break;
    }
    if frame.is_empty() {
        return Vec::new();
    }

    let Some((roll0, fixed0)) = cwpirc_half_decode(&frame[1..6]) else {
        return Vec::new();
    };
    let Some((roll1, fixed1)) = cwpirc_half_decode(&frame[7..12]) else {
        return Vec::new();
    };

    let fixed = (u64::from(fixed0) << 20) | u64::from(fixed1);
    let battery_low = fixed & 0x20 != 0;
    let canonical_id = fixed & !0x20u64;

    // Reassemble the 9+9 base-3 rolling trits into a 28 bit counter.
    let mut rolling_digits = [0u8; 18];
    rolling_digits[0] = roll1[8];
    rolling_digits[1] = roll0[8];
    rolling_digits[2..6].copy_from_slice(&roll1[4..8]);
    rolling_digits[6..10].copy_from_slice(&roll0[4..8]);
    rolling_digits[10..14].copy_from_slice(&roll1[0..4]);
    rolling_digits[14..18].copy_from_slice(&roll0[0..4]);

    let mut rolling_temp = 0u32;
    for digit in rolling_digits {
        rolling_temp = rolling_temp * 3 + u32::from(digit);
    }
    let rolling = rolling_temp.reverse_bits() >> 4;

    vec![make("Chamberlain-CWPIRC")
        .device(format!("{canonical_id:010x}"))
        .extra("battery_ok", bool_int(!battery_low))
        .extra("rolling", rolling.to_string())
        .extra("mic", "CRC")
        .raw(&frame)]
}

// ---------------------------------------------------------------------------
// danfoss.c — Danfoss CFR Thermostat
// ---------------------------------------------------------------------------
fn danfoss_decode_nibble(byte: u8) -> u8 {
    match byte {
        0x0B => 0xD,
        0x0D => 0xE,
        0x0E => 0x3,
        0x13 => 0x4,
        0x15 => 0xA,
        0x16 => 0xF,
        0x19 => 0x9,
        0x1A => 0x6,
        0x25 => 0x0,
        0x26 => 0x7,
        0x29 => 0x1,
        0x2A => 0x5,
        0x2C => 0xC,
        0x31 => 0xB,
        0x32 => 0x2,
        0x34 => 0x8,
        _ => 0xFF,
    }
}

pub fn danfoss_cfr(bb: &BitBuffer) -> Vec<Decoded> {
    const NUM_BYTES: usize = 10;
    const HEADER: [u8; 2] = [0x36, 0x5c];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    if !(246..=260).contains(&bits) {
        return Vec::new();
    }

    let Some(found) = find_pattern_from(row, &HEADER, 16, 112) else {
        return Vec::new();
    };
    if bits - found < 126 {
        return Vec::new();
    }
    let bit_offset = found + 6;

    let mut bytes = [0u8; NUM_BYTES];
    for (n, out) in bytes.iter_mut().enumerate() {
        let nibble_h = danfoss_decode_nibble(get_byte(row, n * 12 + bit_offset) >> 2);
        let nibble_l = danfoss_decode_nibble(get_byte(row, n * 12 + bit_offset + 6) >> 2);
        if nibble_h > 0xF || nibble_l > 0xF {
            return Vec::new();
        }
        *out = (nibble_h << 4) | nibble_l;
    }

    let crc_calc = crc16(0x1021, 0x0000, &bytes[..NUM_BYTES - 2]);
    if bytes[0] != 0x02 || crc_calc != ((u16::from(bytes[8]) << 8) | u16::from(bytes[9])) {
        return Vec::new();
    }

    let id = (u16::from(bytes[1]) << 8) | u16::from(bytes[2]);
    let switch = match bytes[3] & 0x0F {
        2 => "DAY",
        4 => "TIMER",
        8 => "NIGHT",
        _ => "ERROR",
    };
    let temp_meas = f64::from(bytes[5]) + f64::from(bytes[4]) / 256.0;
    let temp_setp = f64::from(bytes[7]) + f64::from(bytes[6]) / 256.0;

    vec![make("Danfoss-CFR")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp_meas)
        .extra("setpoint_C", format!("{temp_setp:.2} C"))
        .extra("switch", switch)
        .extra("mic", "CRC")
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// directv.c — DirecTV RC66RX remote control
// ---------------------------------------------------------------------------
fn dtv_button_label(id: u8) -> &'static str {
    match id {
        0x01 => "1",
        0x02 => "2",
        0x03 => "3",
        0x04 => "4",
        0x05 => "5",
        0x06 => "6",
        0x07 => "7",
        0x08 => "8",
        0x09 => "9",
        0x0D => "CH UP",
        0x0E => "CH DOWN",
        0x0F => "CH PREV",
        0x10 => "PWR",
        0x11 => "0",
        0x12 => "DASH",
        0x13 => "ENTER",
        0x14 => "DASH REPEAT",
        0x15 => "ENTER REPEAT",
        0x20 => "MENU",
        0x21 => "UP",
        0x22 => "DOWN",
        0x23 => "LEFT",
        0x24 => "RIGHT",
        0x25 => "SELECT",
        0x26 => "EXIT",
        0x27 => "BACK",
        0x28 => "GUIDE",
        0x29 => "ACTIVE",
        0x2A => "LIST",
        0x2B => "LIST REPEAT",
        0x2C => "INFO REPEAT",
        0x2D => "GUIDE REPEAT",
        0x2E => "INFO",
        0x30 => "VCR PLAY",
        0x31 => "VCR STOP",
        0x32 => "VCR PAUSE",
        0x33 => "VCR RWD",
        0x34 => "VCR FFD",
        0x35 => "VCR REC",
        0x36 => "VCR BACK",
        0x37 => "VCR SKIP",
        0x38 => "VCR SKIP REPEAT",
        0x3A => "VCR PLAY REPEAT",
        0x3B => "VCR PAUSE REPEAT",
        0x3C => "VCR RWD REPEAT",
        0x3D => "VCR FFD REPEAT",
        0x3E => "VCR REC REPEAT",
        0x3F => "VCR BACK REPEAT",
        0x41 => "RED",
        0x42 => "YELLOW",
        0x43 => "GREEN",
        0x44 => "BLUE",
        0x45 => "MENU REPEAT",
        0x46 => "ACTIVE REPEAT",
        0x4A => "RED REPEAT",
        0x4B => "YELLOW REPEAT",
        0x4C => "GREEN REPEAT",
        0x4D => "BLUE REPEAT",
        0x51 => "TV: VCR ALERT",
        0x59 => "VOLUME ALERT",
        0x5A => "AV1/AV2/TV: IR ALERT 1",
        0x5B => "DTV: IR ALERT",
        0x5C => "AV1/AV2/TV: IR ALERT 2",
        0x5D => "TV: DTV ALERT",
        0x5E => "AV1: DTV ALERT",
        0x5F => "AV2: DTV ALERT",
        0x60 => "0 REPEAT",
        0x61 => "1 REPEAT",
        0x62 => "2 REPEAT",
        0x63 => "3 REPEAT",
        0x64 => "4 REPEAT",
        0x65 => "5 REPEAT",
        0x66 => "6 REPEAT",
        0x67 => "7 REPEAT",
        0x68 => "8 REPEAT",
        0x69 => "9 REPEAT",
        0x73 => "FORMAT",
        0x75 => "FORMAT REPEAT",
        0x80 => "DTV: DTV&TV POWER ON",
        0x81 => "DTV: DTV&TV POWER OFF",
        0xD6 => "SELECT RELEASE",
        _ => "unknown",
    }
}

/// `bitrow_set_bit`, growing the buffer so trailing zero bits are counted.
fn set_row_bit(row: &mut BitRow, bit_idx: usize, bit_val: bool) {
    while row.bits <= bit_idx {
        row.push_bit(0);
    }
    if bit_val {
        row.bytes[bit_idx / 8] |= 0x80 >> (bit_idx % 8);
    }
}

/// rtl_433's `bitrow_dpwm_decode` (differential PWM to logical bits).
fn dpwm_decode(
    row: &BitRow,
    bit_len: usize,
    start: usize,
) -> (BitRow, usize, usize) {
    let mut buf = BitRow::new();
    let mut buf_pos: i64 = -1;
    let mut cur_symbol_len: i64 = -1;
    let mut sync_pos = start;
    let mut sync_len = 0usize;
    let mut sync_in_progress = true;
    let mut prev_bit = 0xffu32;

    for bitrow_pos in start..bit_len {
        let this_bit = u32::from(row.get_bit(bitrow_pos));
        if this_bit == prev_bit {
            cur_symbol_len += 1;
            if cur_symbol_len > 1 {
                sync_in_progress = true;
            }
        } else {
            if sync_in_progress {
                sync_len = (cur_symbol_len + 1) as usize;
                sync_pos = (bitrow_pos as i64 - cur_symbol_len - 1) as usize;
                buf_pos = -1;
                sync_in_progress = false;
            } else {
                if buf_pos >= 0 {
                    set_row_bit(&mut buf, buf_pos as usize, cur_symbol_len != 0);
                }
                buf_pos += 1;
            }
            cur_symbol_len = 0;
        }
        prev_bit = this_bit;
    }

    // If a sync started at the end of the row, ignore it and the previous bit.
    if sync_in_progress {
        buf_pos -= 1;
    }

    let bit_len_out = if buf_pos < 0 { 0 } else { buf_pos as usize };
    (buf, sync_pos, sync_len)
}

pub fn directv(bb: &BitBuffer) -> Vec<Decoded> {
    const ROW_BITLEN_MIN: usize = 44;
    const ROW_BITLEN_MAX: usize = 99;
    const ROW_SYNC_SHORT_LEN: usize = 5;

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bit_len = row.bits;
    if !(ROW_BITLEN_MIN..=ROW_BITLEN_MAX).contains(&bit_len) {
        return Vec::new();
    }

    let (decoded, _row_sync_pos, row_sync_len) = dpwm_decode(row, bit_len, 0);
    if decoded.bits != 40 {
        return Vec::new();
    }

    let b = row_bytes(&decoded, 5);
    if b[0] != 0x10 {
        return Vec::new();
    }

    let checksum_1 = (u32::from(b[0] >> 4)
        + u32::from(b[0] & 0x0F)
        + u32::from(b[1] >> 4)
        + u32::from(b[1] & 0x0F)
        + u32::from(b[2] >> 4)
        + u32::from(b[2] & 0x0F)
        + u32::from(b[3] >> 4)
        + u32::from(b[3] & 0x0F)
        + u32::from(b[4] >> 4))
        & 0x0F;
    let checksum_2 = u32::from(b[4] & 0x0F);
    if checksum_1 != checksum_2 {
        return Vec::new();
    }

    let device_id = (u32::from(b[1]) << 12) | (u32::from(b[2]) << 4) | u32::from(b[3] >> 4);
    if device_id > 999_999 {
        return Vec::new();
    }

    let button_id = (b[3] << 4) | (b[4] >> 4);
    let event = if row_sync_len > ROW_SYNC_SHORT_LEN {
        "INITIAL"
    } else {
        "REPEAT"
    };

    vec![make("DirecTV-RC66RX")
        .device(format!("{device_id:06}"))
        .extra("button_id", format!("0x{button_id:02X}"))
        .extra("button_name", dtv_button_label(button_id))
        .extra("event", event)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// eberle_instat868r1.c — Eberle Instat 868r1 floor heating thermostat remote
// ---------------------------------------------------------------------------
fn nibble_lsb_first(row: &BitRow, bit_offset: usize) -> u8 {
    let mut val = 0u8;
    for i in 0..4 {
        if row.get_bit(bit_offset + i) != 0 {
            val |= 1 << i;
        }
    }
    val
}

pub fn eberle_instat868r1(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0x00, 0x0f, 0xe0, 0x30];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 30 + 50 {
        return Vec::new();
    }

    let row_len = row.bits;
    let mut search_start = 0usize;
    let mut decoded = BitRow::new();
    let mut mic_ok = false;

    while search_start + 30 + 50 <= row_len {
        let Some(pos) = find_pattern_from(row, &PREAMBLE, 30, search_start) else {
            break;
        };
        if pos + 30 + 50 > row_len {
            break;
        }

        let (candidate, _) = differential_manchester(row, pos + 30, 25);
        if candidate.bits < 25 {
            search_start = pos + 30 + 1;
            continue;
        }

        let checksum: u32 = (0..6)
            .map(|n| u32::from(nibble_lsb_first(&candidate, 1 + n * 4)))
            .sum();
        if (checksum & 0xf) != 0xb {
            search_start = pos + 30 + 1;
            continue;
        }

        decoded = candidate;
        mic_ok = true;
        break;
    }
    if !mic_ok {
        return Vec::new();
    }

    // Gray-decode (cumulative XOR) then complement the 24 data bits.
    let mut gray_bits = [0u8; 24];
    let mut prev = decoded.get_bit(1);
    gray_bits[0] = u8::from(prev == 0);
    for i in 1..24 {
        prev ^= decoded.get_bit(1 + i);
        gray_bits[i] = u8::from(prev == 0);
    }

    let mut nibble = [0u8; 6];
    for n in 0..6 {
        let mut val = 0u8;
        for i in 0..4 {
            val = (val << 1) | gray_bits[n * 4 + i];
        }
        nibble[n] = val;
    }

    let id = (u16::from(nibble[0]) << 8) | (u16::from(nibble[1]) << 4) | u16::from(nibble[2]);
    let action = nibble[3];
    let data = nibble[4];
    let id_odd = id & 1 != 0;

    let command = if action == if id_odd { 0x3 } else { 0xc } {
        "Learn"
    } else if action == if id_odd { 0xb } else { 0x4 } {
        "Reset"
    } else if action == if id_odd { 0xe } else { 0x1 } {
        "On"
    } else if action == if id_odd { 0x5 } else { 0xa } {
        "Off"
    } else {
        "Unknown"
    };

    vec![make("Eberle-Instat868r1")
        .device(format!("{id:03x}"))
        .extra("command", command)
        .extra("action_code", format!("{action:01x}"))
        .extra("data", format!("{data:01x}"))
        .extra("mic", "CHECKSUM")
        .raw(&decoded.bytes)]
}

// ---------------------------------------------------------------------------
// ecodhome.c — EcoDHOME Smart Socket and MCEE Solar monitor
// ---------------------------------------------------------------------------
pub fn ecodhome(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0x2d, 0xd4];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 128 {
        return Vec::new();
    }

    let Some(preamble_pos) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    let start_pos = preamble_pos + 32;
    if start_pos >= row.bits {
        return Vec::new();
    }
    if start_pos + 12 * 8 >= row.bits {
        return Vec::new();
    }

    let msg = get_bytes(row, start_pos, 13);

    let id = (u32::from(msg[0]) << 24)
        | (u32::from(msg[1]) << 16)
        | (u32::from(msg[2]) << 8)
        | u32::from(msg[3]);
    let m_type = (u32::from(msg[4]) << 8) | u32::from(msg[5]);
    let m_subtype = (u32::from(msg[6]) << 8) | u32::from(msg[7]);

    if m_type == 0x7700 {
        let sum = add_bytes(&msg[..11]);
        if (sum & 0xff) != u32::from(msg[11]) {
            return Vec::new();
        }
        if msg[10] != 0x53 {
            return Vec::new();
        }
        let raw = (u32::from(msg[8]) << 8) | u32::from(msg[9]);
        let power_w = (u32::from(msg[9]) << 8) | u32::from(msg[8]);

        let mut d = make("EcoDHOME-SmartSocket")
            .device(format!("{id:08x}"))
            .extra("message_type", format!("{m_type:04x}"))
            .extra("message_subtype", format!("{m_subtype:04x}"));
        if m_subtype == 0x414b {
            d = d.reading(IsmQuantity::PowerW, f64::from(power_w));
        }
        vec![d
            .extra("raw", format!("{raw:06x}"))
            .extra("mic", "CHECKSUM")
            .raw(&msg)]
    } else {
        let sum = add_bytes(&msg[..9]) + 0x35;
        if (sum & 0xff) != u32::from(msg[9]) {
            return Vec::new();
        }
        if msg[10] != 0x55 {
            return Vec::new();
        }
        if msg[11] != 0x00 {
            return Vec::new();
        }
        let raw = (u32::from(msg[6]) << 16) | (u32::from(msg[7]) << 8) | u32::from(msg[8]);
        let power_w = (u32::from(msg[7].wrapping_sub(0x33)) << 8)
            | u32::from(msg[6].wrapping_sub(0x33));

        let mut d = make("EcoDHOME-Transmitter")
            .device(format!("{id:08x}"))
            .extra("message_type", format!("{m_type:04x}"));
        if m_type == 0x3eb3 {
            d = d.reading(IsmQuantity::PowerW, f64::from(power_w));
        }
        vec![d
            .extra("raw", format!("{raw:06x}"))
            .extra("mic", "CHECKSUM")
            .raw(&msg)]
    }
}

// ---------------------------------------------------------------------------
// ecoeye.c — Eco-Eye solar PV/grid current monitor
// ---------------------------------------------------------------------------
pub fn ecoeye(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(preamble_pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let start_pos = preamble_pos + 24;
    if start_pos >= row.bits {
        return Vec::new();
    }
    if start_pos + 5 * 8 > row.bits {
        return Vec::new();
    }

    let msg = get_bytes(row, start_pos, 5);
    let sum = add_bytes(&msg[..4]);
    if (sum & 0xff) != u32::from(msg[4]) {
        return Vec::new();
    }

    let pv = (u32::from(msg[0]) << 8) | u32::from(msg[1]);
    let used = (u32::from(msg[2]) << 8) | u32::from(msg[3]);

    vec![make("EcoEye")
        .reading(IsmQuantity::CurrentA, f64::from(used) * 0.01)
        .extra("current_pv_A", format!("{:.2} A", f64::from(pv) * 0.01))
        .extra("mic", "CHECKSUM")
        .raw(&msg)]
}

// ---------------------------------------------------------------------------
// en2058.c — EN2058 four probe temperature sensor
// ---------------------------------------------------------------------------
pub fn en2058(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xff, 0xfe, 0x00, 0x00];

    if bb.rows.len() != 1 || bb.rows[0].bits < 174 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let bits = row.bits;
    let mut offset = 0usize;

    for _ in 0..9 {
        let Some(found) = find_pattern_from(row, &PREAMBLE, 30, offset) else {
            return Vec::new();
        };
        offset = found + 30;

        // Check that all data up to and including the fixed filler is present.
        if offset + 56 + 24 + 16 + 8 + 8 + 144 > bits {
            return Vec::new();
        }

        let id_bytes = get_bytes(row, offset + 56, 3);
        let id = (u32::from(id_bytes[0]) << 16)
            | (u32::from(id_bytes[1]) << 8)
            | u32::from(id_bytes[2]);

        let data_bytes = get_bytes(row, offset + 80, 10);
        let checksum = (0x56
            + add_bytes(&id_bytes)
            + add_bytes(&data_bytes[..8]))
            & 0xff;
        if checksum != u32::from(data_bytes[9]) {
            continue;
        }

        let mut raw_temp = [0u16; 4];
        for (k, item) in raw_temp.iter_mut().enumerate() {
            *item = (u16::from(data_bytes[k * 2]) << 8) | u16::from(data_bytes[k * 2 + 1]);
        }
        let temps: [f64; 4] = raw_temp.map(|raw| (f64::from(raw) - 900.0) * 0.1);

        // Values below 0x100 are status codes; 0x00c8 means "disconnected".
        for (raw, temp) in raw_temp.iter().zip(temps.iter()) {
            if *raw >= 0xff && !(-4.0..=572.0).contains(temp) {
                return Vec::new();
            }
        }

        let has_sequence = offset + 320 <= bits;
        let sequence = if has_sequence {
            get_byte(row, offset + 304)
        } else {
            0
        };

        let mut d = make("EN2058").device(id.to_string());
        for (k, (raw, temp)) in raw_temp.iter().zip(temps.iter()).enumerate() {
            if *raw != 0x00c8 {
                d = d.extra(&format!("temperature_{}_F", k + 1), format!("{temp:.1} F"));
            }
        }
        if has_sequence {
            d = d.extra("sequence", sequence.to_string());
        }
        return vec![d
            .extra("mic", "CHECKSUM")
            .raw(&data_bytes)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// fsl_scoreboard.c — FSL cricket scoreboard controller
// ---------------------------------------------------------------------------
pub fn fsl_scoreboard(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0xaa, 0xaa];
    const SYNC: [u8; 1] = [0xe0];

    for row in &bb.rows {
        let bits = row.bits;
        if bits < 700 {
            continue;
        }

        let Some(preamble_pos) = row.find_pattern(&PREAMBLE, 32) else {
            continue;
        };
        if preamble_pos + 38 + 72 >= bits {
            continue;
        }

        // We expect ten blocks, but only need one good one.
        let mut block_pos = preamble_pos + 38;
        while block_pos + 72 < bits {
            if !row.pattern_at(&SYNC, 3, block_pos) {
                block_pos += 72;
                continue;
            }

            let data_start = block_pos + 3;
            let (decoded, _) = manchester_strict(row, data_start, 32);
            if decoded.bits < 32 {
                block_pos += 72;
                continue;
            }

            let b = row_bytes(&decoded, 4);
            let pos3 = b[0] >> 4;
            let field_id = b[0] & 0x0f;
            let pos2 = b[1] >> 4;
            let hundreds = b[1] & 0x0f;
            let pos1 = b[2] >> 4;
            let tens = b[2] & 0x0f;
            let pos0 = b[3] >> 4;
            let units = b[3] & 0x0f;

            if pos3 != 0x3 || pos2 != 0x2 || pos1 != 0x1 || pos0 != 0x0 {
                block_pos += 72;
                continue;
            }

            let mut value = 0u32;
            if hundreds != 0xf {
                value += u32::from(hundreds) * 100;
            }
            if tens != 0xf {
                value += u32::from(tens) * 10;
            }
            if units != 0xf {
                value += u32::from(units);
            }

            return vec![make("FSL-Scoreboard")
                .device(field_id.to_string())
                .extra("value", value.to_string())
                .raw(&b)];
        }
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// geo_minim.c — GEO minim+ energy monitor
// ---------------------------------------------------------------------------

/// Days from 1970-01-01 to 2007-01-01.
const DAYS_TO_2007: i64 = 13_514;

/// Proleptic Gregorian date from a count of days since the Unix epoch.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (y + i64::from(m <= 2), m, d)
}

fn minim_ct_decode(buf: &[u8], len: usize) -> Vec<Decoded> {
    if buf[3] != 5 || len != 11 {
        return Vec::new();
    }

    let id = format!("{:02X}{:02X}{:02X}", buf[0], buf[1], buf[2]);
    let uptime_raw = (u32::from(buf[6]) << 16) | (u32::from(buf[7]) << 8) | u32::from(buf[8]);
    let uptime_s = 8 * uptime_raw;

    let mut va = 10 * (u32::from(buf[5]) + (u32::from(buf[4] & 0x0f) << 8));
    if buf[4] & 0x40 != 0 {
        va += 5;
    }

    let flags4 = buf[4] & !0x4f;

    let mut d = make("GEO-minimCT")
        .device(id)
        .extra("power_VA", va.to_string());
    if flags4 != 0x30 {
        d = d.extra("flags4", format!("{flags4:#x}"));
    }
    vec![d
        .extra("uptime_s", uptime_s.to_string())
        .extra("mic", "CRC")
        .raw(buf)]
}

fn minim_display_decode(buf: &[u8], len: usize) -> Vec<Decoded> {
    if buf[3] != 42 || len != 48 {
        return Vec::new();
    }

    let id = format!("{:02X}{:02X}{:02X}", buf[0], buf[1], buf[2]);

    let watts = 5 * (u32::from(buf[4]) + (u32::from(buf[5] & 0x7f) << 8));
    let flags5 = buf[5] & !0x7f;
    let wh = u32::from(buf[14]) + (u32::from(buf[15] & 0x07) << 8);
    let flags15 = buf[15] & !0x07;

    // Date/time @30..33, day 0 = 1/1/2007; mktime() normalises the fields.
    let day_offset = u32::from(buf[30]) + (u32::from(buf[31]) << 8);
    let minutes = u32::from(buf[32] & 0x1f) * 60 + u32::from(buf[33] & 0x3f);
    let extra_days = i64::from(minutes / 1440);
    let hour = (minutes % 1440) / 60;
    let minute = minutes % 60;
    let days = DAYS_TO_2007 + i64::from(day_offset) + extra_days;
    let (year, month, day) = civil_from_days(days);
    let clock = format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}");

    let mut d = make("GEO-minimDP")
        .device(id)
        .reading(IsmQuantity::PowerW, f64::from(watts))
        .reading(IsmQuantity::EnergyKwh, f64::from(wh) * 0.001)
        .extra("clock", clock);
    if flags5 != 0 {
        d = d.extra("flags5", format!("{flags5:#x}"));
    }
    if flags15 != 0x40 {
        d = d.extra("flags15", format!("{flags15:#x}"));
    }

    vec![d.extra("mic", "CRC").raw(buf)]
}

pub fn geo_minim(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE1: [u8; 4] = [0xaa, 0xaa, 0x7b, 0xb9];
    const PREAMBLE2: [u8; 4] = [0x55, 0x55, 0x7b, 0xb9];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let bits = row.bits;

    let mut bitpos = find_pattern_from(row, &PREAMBLE1, 32, 0).map_or(bits, |p| p + 32);
    if bitpos >= bits {
        bitpos = find_pattern_from(row, &PREAMBLE2, 32, 0).map_or(bits, |p| p + 32);
    }
    if bitpos >= bits {
        return Vec::new();
    }
    if bitpos + 32 >= bits {
        return Vec::new();
    }

    let remaining = bits - bitpos;
    let header = get_bytes(row, bitpos, 4);
    let data_length = header[3];
    if data_length != 0x2a && data_length != 0x05 {
        return Vec::new();
    }

    let bytes = (remaining / 8).min(128);
    let crc_len = 4 + usize::from(data_length);
    if crc_len + 2 > bytes {
        return Vec::new();
    }

    let buf = get_bytes(row, bitpos, bytes);
    let crc = crc16(0x8005, 0x0000, &buf[..crc_len]);
    let crc_rcvd = (u16::from(buf[crc_len]) << 8) | u16::from(buf[crc_len + 1]);
    if crc != crc_rcvd {
        return Vec::new();
    }

    match data_length {
        0x2a => minim_display_decode(&buf, bytes),
        0x05 => minim_ct_decode(&buf, bytes),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// govee_h5059.c — Govee water leak detector H5059 / H5830
// ---------------------------------------------------------------------------
const GOVEE_H5059_KEY: &[u8; 128] = b"s6amyEvO8UslCY0eZjgc2S6APCVLgLxzFvL2Z5GWPW7fKVjy2oAU6uiKU3lZCHm62VYQQuCtgxzPgGd8UDRPVZpDRAsh5EdYq1E4j4morJ3vd6tWx8BiWOLDc2I8wKUK";

pub fn govee_h5059(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 3] = [0x2c, 0x4c, 0x4a];
    const SYNC_SKEW1: [u8; 3] = [0x16, 0x26, 0x25];
    const MIN_FRAME: usize = 7;
    const MAX_FRAME: usize = 128;
    const MIN_DECRYPTED_LEN: usize = 19;

    let mut found_row: Option<&BitRow> = None;
    let mut sync_pos = 0usize;
    for row in &bb.rows {
        if row.bits < 8 * MIN_FRAME {
            continue;
        }
        if let Some(pos) = row.find_pattern(&SYNC, 24) {
            found_row = Some(row);
            sync_pos = pos;
            break;
        }
        if let Some(pos) = row.find_pattern(&SYNC_SKEW1, 24) {
            found_row = Some(row);
            sync_pos = pos + 1;
            break;
        }
    }
    let Some(row) = found_row else {
        return Vec::new();
    };

    let sync_pos = sync_pos + 24;
    let bits_after_sync = row.bits - sync_pos;
    if bits_after_sync < 8 * 4 {
        return Vec::new();
    }

    let bytes_after_sync = (bits_after_sync / 8).min(MAX_FRAME);
    let frame = get_bytes(row, sync_pos, bytes_after_sync);

    let outer_len = usize::from(frame[0]);
    if !(4..=MAX_FRAME - 1).contains(&outer_len) {
        return Vec::new();
    }
    if bytes_after_sync < 1 + outer_len {
        return Vec::new();
    }

    let seed = usize::from(frame[1]);
    let enc_len = outer_len - 3;
    let crc_offs = 2 + enc_len;
    if !(8..=64).contains(&enc_len) {
        return Vec::new();
    }

    let crc_calc = crc16(0x1021, 0x1d0f, &frame[2..2 + enc_len]);
    let crc_recv = (u16::from(frame[crc_offs]) << 8) | u16::from(frame[crc_offs + 1]);
    if crc_calc != crc_recv {
        return Vec::new();
    }

    let mut dec = vec![0u8; enc_len];
    for i in 0..enc_len {
        dec[i] = frame[2 + i] ^ GOVEE_H5059_KEY[(i + seed) % 128];
    }

    if enc_len < MIN_DECRYPTED_LEN {
        return Vec::new();
    }

    let msg_class = dec[0];
    let id_wire = (u32::from(dec[1]) << 24)
        | (u32::from(dec[2]) << 16)
        | (u32::from(dec[3]) << 8)
        | u32::from(dec[4]);
    // The canonical ID swaps the two 16 bit halves relative to wire order.
    let id = ((id_wire & 0xffff) << 16) | ((id_wire >> 16) & 0xffff);

    let field = |offset: usize| -> i32 {
        if enc_len > offset {
            i32::from(dec[offset])
        } else {
            -1
        }
    };
    let subtype = field(13);
    let leak_top = field(14);
    let leak_bottom = field(15);
    let leak_alarm = field(17);

    let mut leak_status = -1i32; // -1 unknown, 0 dry, 1 wet
    let mut battery_pct: Option<u8> = None;
    let mut is_h5830 = false;

    let event = if msg_class == 0x11 {
        if dec[9] == 0x13 {
            is_h5830 = true;
        }
        if dec[11] <= 100 {
            battery_pct = Some(dec[11]);
        }
        match subtype {
            0x00 => "Power On",
            0x05 => {
                leak_status = 0;
                "Button Press"
            }
            0x06 if leak_alarm != 0 && (leak_top == 1 || leak_bottom == 1) => {
                leak_status = 1;
                "Water Leak"
            }
            0x07 => "Post Alarm",
            _ => "Telemetry",
        }
    } else if msg_class == 0x01 {
        "Pairing"
    } else if msg_class == 0x02 {
        "Class 0x02"
    } else {
        return Vec::new();
    };

    let model = if is_h5830 {
        "Govee-H5830"
    } else {
        "Govee-H5059"
    };

    let mut d = make(model)
        .device(format!("{id:08x}"))
        .extra("id_wire", format!("{id_wire:08x}"))
        .extra("event", event)
        .extra("msg_class", format!("0x{msg_class:02x}"));
    if subtype >= 0 {
        d = d.extra("subtype", format!("0x{subtype:02x}"));
    }
    if leak_status >= 0 {
        d = d.extra("detect_wet", leak_status.to_string());
    }
    if leak_status == 1 {
        d = d
            .extra("leak_top", bool_int(leak_top == 1))
            .extra("leak_bottom", bool_int(leak_bottom == 1));
    }
    if let Some(pct) = battery_pct {
        d = d
            .extra("battery_ok", format!("{:.2}", f64::from(pct) * 0.01))
            .extra("battery_pct", pct.to_string());
    }

    vec![d.extra("mic", "CRC").raw(&frame[..1 + outer_len])]
}

// ---------------------------------------------------------------------------
// ikea_sparsnas.c — IKEA Sparsnäs energy meter monitor
// ---------------------------------------------------------------------------
const IKEA_SPARSNAS_ID_KEY_SUB: u32 = 0x5D38_E8CB;
static IKEA_SPARSNAS_SENSOR_ID: AtomicU32 = AtomicU32::new(0);

fn ikea_sparsnas_brute_force_encryption(buffer: &[u8]) -> u32 {
    let b5 = buffer[5];
    let b6 = buffer[6];
    let b7 = buffer[7];
    let b8 = buffer[8];
    let battery_enc = buffer[17];
    let d3 = b8 ^ 0x47;

    for k0 in 0..0xFFu32 {
        let d0 = b5 ^ (k0 as u8);
        if d0 > 0x0F {
            continue;
        }
        for k1 in 0..0xFFu32 {
            let d1 = b6 ^ (k1 as u8);
            for k2 in 0..0xFFu32 {
                let d2 = b7 ^ (k2 as u8);
                let battery_dec = battery_enc ^ (k2 as u8);
                let dec_sensor_id = (u32::from(d0) << 24)
                    | (u32::from(d1) << 16)
                    | (u32::from(d2) << 8)
                    | u32::from(d3);
                if dec_sensor_id > 999_999 {
                    continue;
                }
                for k4 in 0..0xFFu32 {
                    let key_sensor_id = ((k0 << 24) | (k4 << 16) | (k2 << 8) | k1)
                        .wrapping_add(IKEA_SPARSNAS_ID_KEY_SUB);
                    if dec_sensor_id == key_sensor_id && battery_dec <= 100 {
                        return dec_sensor_id;
                    }
                }
            }
        }
    }
    0
}

pub fn ikea_sparsnas(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xAA, 0xAA, 0xD2, 0x01];
    const MESSAGE_BITLEN: usize = 160;
    const PULSES_PER_KWH: u32 = 1000;

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    if !(160..=260).contains(&bits) {
        return Vec::new();
    }

    let Some(bitpos) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    if bits == bitpos || bitpos + MESSAGE_BITLEN > bits {
        return Vec::new();
    }

    let buffer = get_bytes(row, bitpos + 32, 20);
    let crc_calc = crc16(0x8005, 0xffff, &buffer[..18]);
    let crc_recv = (u16::from(buffer[18]) << 8) | u16::from(buffer[19]);
    if crc_recv != crc_calc {
        return Vec::new();
    }

    let mut sensor_id = IKEA_SPARSNAS_SENSOR_ID.load(Ordering::Relaxed);
    if sensor_id == 0 {
        sensor_id = ikea_sparsnas_brute_force_encryption(&buffer);
        IKEA_SPARSNAS_SENSOR_ID.store(sensor_id, Ordering::Relaxed);
    }

    let sensor_id_sub = sensor_id.wrapping_sub(IKEA_SPARSNAS_ID_KEY_SUB);
    let key = [
        (sensor_id_sub >> 24) as u8,
        sensor_id_sub as u8,
        (sensor_id_sub >> 8) as u8,
        0x47,
        (sensor_id_sub >> 16) as u8,
    ];

    let mut decrypted = [0u8; 18];
    decrypted[..5].copy_from_slice(&buffer[..5]);
    for i in 0..13 {
        decrypted[5 + i] = buffer[5 + i] ^ key[i % 5];
    }

    let rcv_sensor_id = (u32::from(decrypted[5]) << 24)
        | (u32::from(decrypted[6]) << 16)
        | (u32::from(decrypted[7]) << 8)
        | u32::from(decrypted[8]);

    if sensor_id == 0 || rcv_sensor_id != sensor_id {
        return vec![make("Ikea-Sparsnas")
            .device(sensor_id.to_string())
            .extra("mic", "CRC")
            .raw(&buffer)];
    }

    if decrypted[0] != 0x11 || decrypted[3] != 0x07 {
        return Vec::new();
    }

    let sequence = (u32::from(decrypted[9]) << 8) | u32::from(decrypted[10]);
    let effect = (u32::from(decrypted[11]) << 8) | u32::from(decrypted[12]);
    let pulses = (u32::from(decrypted[13]) << 24)
        | (u32::from(decrypted[14]) << 16)
        | (u32::from(decrypted[15]) << 8)
        | u32::from(decrypted[16]);
    let battery = decrypted[17];
    let mode = decrypted[4] ^ 0x0f;
    let cumulative_kwh = f64::from(pulses) / f64::from(PULSES_PER_KWH);

    vec![make("Ikea-Sparsnas")
        .device(rcv_sensor_id.to_string())
        .extra("sequence", sequence.to_string())
        .extra("battery_ok", format!("{:.2}", f64::from(battery) * 0.01))
        .extra("pulses_per_kWh", PULSES_PER_KWH.to_string())
        .reading(IsmQuantity::EnergyKwh, cumulative_kwh)
        .extra("effect", format!("{effect}W"))
        .extra("pulses", pulses.to_string())
        .extra("mode", mode.to_string())
        .extra("mic", "CRC")
        .raw(&buffer)]
}

// ---------------------------------------------------------------------------
// olympia_9571.c — Olympia Protect 9571 alarm system sensors
// ---------------------------------------------------------------------------
pub fn olympia_9571(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xAA, 0x2D, 0xD4];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(preamble_pos) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let bit_offset = preamble_pos + 24;
    if bit_offset >= row.bits {
        return Vec::new();
    }
    if bit_offset + 6 * 8 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, bit_offset, 6);

    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let marker_a = (b[3] >> 4) & 0x0f;
    let marker_b = b[3] & 0x07;
    let batt_weak = (b[4] >> 7) & 0x01;
    let batt_crit = (b[4] >> 6) & 0x01;
    let device_class = (b[4] >> 4) & 0x03;
    let sensor_type = (b[4] >> 1) & 0x07;
    let sensor_state = b[4] & 0x01;

    if marker_a != 0x8 || marker_b != 0x6 {
        return Vec::new();
    }
    if (add_bytes(&b[..5]) & 0xff) != u32::from(b[5]) {
        return Vec::new();
    }

    let mut subtype = None;
    let mut state = None;
    let mut cmd = None;

    if device_class == 0x0 {
        match sensor_type {
            0x4 => {
                subtype = Some("Contact");
                state = Some(if sensor_state != 0 { "open" } else { "closed" });
            }
            0x7 => {
                subtype = Some("PIR-Motion");
                state = Some(if sensor_state != 0 { "motion" } else { "idle" });
            }
            _ => return Vec::new(),
        }
    } else if device_class == 0x1 {
        subtype = Some("Keyfob");
        cmd = Some(match sensor_type {
            0x3 => "Disarm",
            0x4 => "Arm Home + Siren",
            0x5 => "Arm Siren Only",
            0x6 => "Arm Home Only",
            0x7 => "SOS",
            _ => "Unknown",
        });
    } else {
        return Vec::new();
    }

    let mut d = make("Olympia-9571")
        .device(format!("{id:06x}"))
        .extra("subtype", subtype.unwrap_or(""));
    if let Some(state) = state {
        d = d.extra("state", state);
    }
    if let Some(cmd) = cmd {
        d = d
            .extra("cmd", cmd)
            .extra("cmd_id", u32::from(sensor_type).to_string());
    }

    vec![d
        .extra("battery_ok", bool_int(batt_weak == 0 && batt_crit == 0))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// quinetic.c — Quinetic switches and sensors
// ---------------------------------------------------------------------------
pub fn quinetic(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 2] = [0xA4, 0x23];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if !(110..=140).contains(&row.bits) {
        return Vec::new();
    }

    let Some(sync_index) = row.find_pattern(&SYNC, 16) else {
        return Vec::new();
    };

    let b = get_bytes(row, sync_index + 16, 5);
    if crc16(0x1021, 0x1D0F, &b) != 0 {
        return Vec::new();
    }

    let switch_channel = b[2];
    if switch_channel == 192 {
        // "Button release": the button number is unknown.
        return Vec::new();
    }

    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);

    vec![make("Quinetic")
        .device(format!("{id:04x}"))
        .extra("channel", switch_channel.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// srsmith_pool_srs_2c_tx.c — SRSmith pool light remote SRS-2C-TX
// ---------------------------------------------------------------------------
pub fn srsmith_pool_srs_2c_tx(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 5] = [0xaa, 0xd3, 0x91, 0xd3, 0x91];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 120 || row.bits > 144 {
        return Vec::new();
    }

    let Some(preamble_pos) = row.find_pattern(&PREAMBLE, 40) else {
        return Vec::new();
    };
    let start_pos = preamble_pos + 40;
    if start_pos >= row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, start_pos, 10);
    let unknown_field = (u32::from(b[1]) << 24)
        | (u32::from(b[2]) << 16)
        | (u32::from(b[3]) << 8)
        | u32::from(b[4]);

    // Transmitted pin: inverted, reversed, bottom nibble.
    let reversed_pin = reverse8(!b[5]);

    let button_id = b[6];
    let button_string = match button_id {
        0x0d => "On/Off Channel 1",
        0x1f => "On/Off Channel 2",
        0x07 => "Color Sync",
        0x0b => "ON/OFF Control - M",
        _ => "Unknown",
    };

    // Sub-packet parity is computed but, as upstream, only the total CRC gates.
    let _sub_packet_parity = b[7];
    let _calculated_sub_packet_parity = crc8(0x01, 0x01, &b[1..7]);

    let total_crc = (u16::from(b[8]) << 8) | u16::from(b[9]);
    let calculated_total_crc = crc16(0x8005, 0xFFFF, &b[..8]);
    if total_crc != calculated_total_crc {
        return Vec::new();
    }

    vec![make("SRSmith-SRS2CTX")
        .device(reversed_pin.to_string())
        .extra("button_press", format!("{button_id:02x}"))
        .extra("button_press_name", button_string)
        .extra("unknown", format!("{unknown_field:08x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // ced7000.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                ..OokSpec::pcm(1300.0, 3500.0, 9000.0)
            },
            ced7000,
        ),
        // chamberlain_cwpirc.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(25.0, 0.0, 500.0), chamberlain_cwpirc),
        // danfoss.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(100.0, 0.0, 500.0), danfoss_cfr),
        // directv.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(600.0, 30000.0, 50000.0), directv),
        // eberle_instat868r1.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(400.0, 0.0, 8000.0), eberle_instat868r1),
        // ecodhome.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(250.0, 0.0, 6000.0), ecodhome),
        // ecoeye.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(200.0, 0.0, 8100.0), ecoeye),
        // en2058.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(100.0, 0.0, 4000.0), en2058),
        // fsl_scoreboard.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(528.0, 0.0, 3000.0), fsl_scoreboard),
        // geo_minim.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(24.0, 0.0, 3000.0), geo_minim),
        // govee_h5059.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(100.0, 0.0, 2000.0), govee_h5059),
        // ikea_sparsnas.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(27.0, 1000.0, 3000.0), ikea_sparsnas),
        // olympia_9571.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(366.0, 0.0, 5000.0), olympia_9571),
        // quinetic.c: FSK_PULSE_PCM (tolerance 1 us)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 1.0,
                ..OokSpec::pcm(10.0, 0.0, 120.0)
            },
            quinetic,
        ),
        // srsmith_pool_srs_2c_tx.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(100.0, 0.0, 4096.0),
            srsmith_pool_srs_2c_tx,
        ),
    ]
}
