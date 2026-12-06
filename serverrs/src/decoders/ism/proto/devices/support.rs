//! Small helpers shared by the mechanically ported rtl_433 decoders.
//!
//! The C decoders use `bitbuffer_*`, `bitrow_get_*`, `reverse8`, `bcd`, the
//! CRC/LFSR routines and `data_make`. These are the Rust equivalents used by
//! the device ports, kept deliberately close to the upstream behaviour.
#![allow(dead_code)]

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow};
use crate::decoders::ism::types::IsmProtocol;

use super::super::Decoded;

#[allow(unused_imports)]
pub use crate::decoders::ism::crc::{crc16, crc8};

/// A decoded report for a bulk-ported device.
pub fn make(model: &str) -> Decoded {
    Decoded::simple(IsmProtocol::Rtl433, model)
}

/// Extract up to 64 bits, MSB first.
pub fn get_bits(row: &BitRow, start: usize, len: usize) -> u64 {
    let mut out = 0u64;
    for i in 0..len.min(64) {
        out = (out << 1) | u64::from(row.get_bit(start + i));
    }
    out
}

/// One byte starting at an arbitrary bit offset (`bitrow_get_byte`).
pub fn get_byte(row: &BitRow, start: usize) -> u8 {
    get_bits(row, start, 8) as u8
}

/// `n` bytes starting at an arbitrary bit offset.
pub fn get_bytes(row: &BitRow, start: usize, n: usize) -> Vec<u8> {
    (0..n).map(|i| get_byte(row, start + i * 8)).collect()
}

/// The first `n` bytes of a row (`bitrow_get_bytes` from bit zero).
pub fn row_bytes(row: &BitRow, n: usize) -> Vec<u8> {
    get_bytes(row, 0, n)
}

/// rtl_433's `bitbuffer_find_repeated_row`: a full-row comparison, not a
/// prefix comparison, and the chosen row must be at least `min_bits` long.
pub fn repeated_row(bb: &BitBuffer, min_repeats: usize, min_bits: usize) -> Option<&BitRow> {
    bb.rows.iter().find(|row| {
        row.bits >= min_bits
            && bb
                .rows
                .iter()
                .filter(|other| {
                    other.bits == row.bits
                        && other.bytes[..row.bytes.len().min(other.bytes.len())]
                            == row.bytes[..row.bytes.len().min(other.bytes.len())]
                })
                .count()
                >= min_repeats
    })
}

/// rtl_433's `crc4`: MSB-first CRC-4. The result is in the low nibble.
pub fn crc4(poly: u8, init: u8, data: &[u8]) -> u8 {
    let mut rem = u16::from(init) << 4;
    let poly = u16::from(poly) << 4;
    for &b in data {
        rem ^= u16::from(b);
        for _ in 0..8 {
            rem = if rem & 0x80 != 0 {
                (rem << 1) ^ poly
            } else {
                rem << 1
            };
            rem &= 0x1FF;
        }
    }
    ((rem >> 4) & 0x0F) as u8
}

/// rtl_433's `crc8le`: reflected CRC-8 with the polynomial also reflected.
pub fn crc8le(poly: u8, init: u8, data: &[u8]) -> u8 {
    let mut crc = reverse8(init);
    let poly = reverse8(poly);
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ poly
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// rtl_433's `crc16lsb`: reflected CRC-16 (caller passes the reflected
/// polynomial, e.g. `0x00b2` for `0x4d0f`).
pub fn crc16le(poly: u16, init: u16, data: &[u8]) -> u16 {
    let mut crc = init;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ poly
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// rtl_433's `extract_bytes_uart_8n1`: 1 start bit, 8 data bits LSB-first,
/// 1 stop bit.
pub fn uart_8n1(row: &BitRow, offset: usize, num_bits: usize, dst: &mut [u8]) -> usize {
    let mut ret = 0usize;
    let mut pos = offset;
    let mut left = num_bits;
    while left >= 10 && ret < dst.len() {
        let start = row.get_bit(pos);
        pos += 1;
        let data = get_byte(row, pos);
        pos += 8;
        let stop = row.get_bit(pos);
        pos += 1;
        if start != 0 || stop != 1 {
            break;
        }
        dst[ret] = reverse8(data);
        ret += 1;
        left -= 10;
    }
    ret
}

/// rtl_433's `extract_bytes_uart_8o1`: 1 start bit (must be 1), 8 data bits
/// (not reversed), odd parity, 1 stop bit (must be 0).
pub fn uart_8o1(row: &BitRow, offset: usize, num_bits: usize, dst: &mut [u8]) -> usize {
    let mut ret = 0usize;
    let mut pos = offset;
    let mut left = num_bits;
    while left >= 11 && ret < dst.len() {
        let start = row.get_bit(pos);
        pos += 1;
        let data = get_byte(row, pos);
        pos += 8;
        let parity = row.get_bit(pos);
        pos += 1;
        let stop = row.get_bit(pos);
        pos += 1;
        if start != 1 || parity != parity8(data) || stop != 0 {
            break;
        }
        dst[ret] = data;
        ret += 1;
        left -= 11;
    }
    ret
}

/// rtl_433's `reverse8`.
pub fn reverse8(mut b: u8) -> u8 {
    b = (b & 0xF0) >> 4 | (b & 0x0F) << 4;
    b = (b & 0xCC) >> 2 | (b & 0x33) << 2;
    (b & 0xAA) >> 1 | (b & 0x55) << 1
}

/// rtl_433's `reflect_bytes`: reverse the bits inside every byte.
pub fn reflect_bytes(bytes: &mut [u8]) {
    for b in bytes {
        *b = reverse8(*b);
    }
}

/// Reverse the low `bits` bits of a value, keeping the result right-aligned.
pub fn reverse_bits(value: u64, bits: usize) -> u64 {
    let mut out = 0u64;
    for i in 0..bits {
        out = (out << 1) | ((value >> i) & 1);
    }
    out
}

/// Binary-coded decimal, as rtl_433's `bcd`.
pub fn bcd(v: u8) -> u8 {
    (v & 0x0F) + 10 * (v >> 4)
}

pub fn add_bytes(bytes: &[u8]) -> u32 {
    bytes.iter().map(|b| u32::from(*b)).sum()
}

/// Sum of all nibbles, as rtl_433's `add_nibbles`.
pub fn add_nibbles(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .map(|b| u32::from(b >> 4) + u32::from(b & 0x0F))
        .sum()
}

pub fn xor_bytes(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a ^ b)
}

pub fn parity8(mut b: u8) -> u8 {
    b ^= b >> 4;
    b &= 0x0F;
    ((0x6996u16 >> b) & 1) as u8
}

pub fn parity_bytes(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a ^ parity8(*b))
}

pub fn lfsr_digest8(message: &[u8], gen: u8, key: u8) -> u8 {
    let mut sum = 0u8;
    let mut key = key;
    for &data in message {
        for i in (0..8).rev() {
            if (data >> i) & 1 != 0 {
                sum ^= key;
            }
            key = if key & 1 != 0 {
                (key >> 1) ^ gen
            } else {
                key >> 1
            };
        }
    }
    sum
}

pub fn lfsr_digest8_reflect(message: &[u8], gen: u8, key: u8) -> u8 {
    let mut sum = 0u8;
    let mut key = key;
    for &data in message.iter().rev() {
        for i in 0..8 {
            if (data >> i) & 1 != 0 {
                sum ^= key;
            }
            key = if key & 0x80 != 0 {
                (key << 1) ^ gen
            } else {
                key << 1
            };
        }
    }
    sum
}

pub fn lfsr_digest16(message: &[u8], gen: u16, key: u16) -> u16 {
    let mut sum = 0u16;
    let mut key = key;
    for &data in message {
        for i in (0..8).rev() {
            if (data >> i) & 1 != 0 {
                sum ^= key;
            }
            key = if key & 1 != 0 {
                (key >> 1) ^ gen
            } else {
                key >> 1
            };
        }
    }
    sum
}

pub fn sign_extend(value: u64, bits: usize) -> i64 {
    let shift = 64usize.saturating_sub(bits);
    ((value << shift) as i64) >> shift
}
