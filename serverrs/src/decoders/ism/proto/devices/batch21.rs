#![allow(dead_code)]

//! Batch 21 of the native rtl_433 device port: utility meters, energy monitors
//! and the ERT / Badger / Orion endpoint protocols.
//!
//! Each function follows the corresponding `src/devices/*.c` callback closely;
//! the section comments name the upstream file. The line codes these devices
//! use (PCM, PWM, Manchester zerobit) are all produced by the native slicer, so
//! the decode callbacks work on the sliced rows like the C originals do.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

/// `bitbuffer_search` starting at an arbitrary bit offset.
fn find_pattern_from(row: &BitRow, pattern: &[u8], bits: usize, from: usize) -> Option<usize> {
    if bits == 0 || row.bits < bits || from > row.bits - bits {
        return None;
    }
    (from..=row.bits - bits).find(|&at| row.pattern_at(pattern, bits, at))
}

/// `bitrow_snprint` for a bit span: lowercase hex of the covering bytes.
fn hex_bits(row: &BitRow, start: usize, bits: usize) -> String {
    let n = bits.div_ceil(8);
    let mut out = String::with_capacity(n * 2);
    for b in get_bytes(row, start, n) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_upper(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02X}"));
    }
    out
}

fn hex_upper_prefix(bytes: &[u8]) -> String {
    format!("0x{}", hex_upper(bytes))
}

// ---------------------------------------------------------------------------
// apator_metra_eitn30.c / apator_metra_erm30.c
//
// FSK_PULSE_PCM 25/25 us, reset 5000 us. Both devices share the IBM whitening
// key, the CRC-16/IBM check and the nibble substitution table; only the frame
// length and the decoded payload layout differ.
// ---------------------------------------------------------------------------

/// The IBM whitening key; the first 22 bytes are shared by the Apator frames
/// and the full 23-byte sequence is the Orion endpoint key.
const IBM_WHITEN_KEY: [u8; 23] = [
    0xff, 0xe1, 0x1d, 0x9a, 0xed, 0x85, 0x33, 0x24, 0xea, 0x7a, 0xd2, 0x39, 0x70, 0x97, 0x57, 0x0a,
    0x54, 0x7d, 0x2d, 0xd8, 0x6d, 0x0d, 0xba,
];

const APATOR_NIBBLE_MAP: [u8; 16] = [
    0x0, 0x7, 0xf, 0x9, 0xe, 0xd, 0x3, 0x4, 0x2, 0x6, 0xc, 0xb, 0x1, 0x8, 0xa, 0x5,
];

/// Extract, unwhiten and CRC-check one Apator frame after the `aa aa 69 9a`
/// preamble/sync. `expect_len` is the XOR-0xff encoded length field value.
fn apator_frame(
    row: &BitRow,
    start: usize,
    expect_len: usize,
    max_len: usize,
) -> Option<(Vec<u8>, usize)> {
    let len = usize::from(get_byte(row, start) ^ 0xff);
    if len != expect_len {
        return None;
    }
    let mut frame = get_bytes(row, start, max_len);
    for (i, byte) in frame.iter_mut().enumerate().take(len + 3) {
        *byte ^= IBM_WHITEN_KEY[i];
    }
    let frame_crc = (u16::from(frame[len + 1]) << 8) | u16::from(frame[len + 2]);
    if crc16(0x8005, 0xffff, &frame[..len + 1]) != frame_crc {
        return None;
    }
    Some((frame, len))
}

/// Nibble-substitution decryption of the `len`-byte encrypted payload.
fn apator_payload(frame: &[u8], len: usize) -> Vec<u8> {
    let mut p = vec![0u8; len];
    for i in 0..2 * len {
        let shift = if i % 2 == 1 { 0 } else { 4 };
        let encr = (frame[1 + i / 2] >> shift) & 0x0f;
        p[i / 2] |= APATOR_NIBBLE_MAP[usize::from(encr)] << shift;
    }
    p
}

/// Apator Metra E-ITN 30 heat cost allocator (FSK_PULSE_PCM).
pub fn apator_metra_eitn30(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let Some(start) = row.find_pattern(&[0xaa, 0xaa, 0x69, 0x9a], 32) else {
        return Vec::new();
    };
    let Some((frame, len)) = apator_frame(row, start + 32, 0x11, 20) else {
        return Vec::new();
    };
    let p = apator_payload(&frame, len);

    let id = (u32::from(p[3]) << 24
        | u32::from(p[2]) << 16
        | u32::from(p[1]) << 8
        | u32::from(p[0]))
        ^ 0x3800_0000;
    let current = (u16::from(p[11]) << 8) | u16::from(p[10]);
    let last_yr = (u16::from(p[5]) << 8) | u16::from(p[4]);
    let date = (u16::from(p[13]) << 8) | u16::from(p[12]);
    let day = date & 0x1f;
    let month = (date >> 5) & 0x0f;
    let year = (date >> 9) & 0x7f;
    let date_str = format!("{:04}-{:02}-{:02}", 2000 + year, month, day);

    vec![make("ApatorMetra-EITN30")
        .device(id.to_string())
        .extra("len", len.to_string())
        .extra("current_heating", current.to_string())
        .extra("last_yr_heating", last_yr.to_string())
        .extra("date", date_str)
        .extra("mic", "CRC")
        .raw(&frame[..len + 3])]
}

/// Apator Metra E-RM 30 water meter (FSK_PULSE_PCM).
pub fn apator_metra_erm30(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let Some(start) = row.find_pattern(&[0xaa, 0xaa, 0x69, 0x9a], 32) else {
        return Vec::new();
    };
    let Some((frame, len)) = apator_frame(row, start + 32, 0x13, 22) else {
        return Vec::new();
    };
    let p = apator_payload(&frame, len);

    let id = (u32::from(p[3]) << 24
        | u32::from(p[2]) << 16
        | u32::from(p[1]) << 8
        | u32::from(p[0]))
        ^ 0x3000_0000;
    let vol_raw = ((u32::from(p[7]) << 24
        | u32::from(p[6]) << 16
        | u32::from(p[5]) << 8
        | u32::from(p[4]))
        & 0x0fff_ffff)
        >> 3;
    let volume = f64::from(vol_raw) / 1000.0;
    let date = (u16::from(p[16]) << 8) | u16::from(p[15]);
    let day = date & 0x1f;
    let month = (date >> 5) & 0x0f;
    let year = (date >> 9) & 0x7f;
    let date_str = format!("{:04}-{:02}-{:02}", 2000 + year, month, day);

    vec![make("ApatorMetra-ERM30")
        .device(id.to_string())
        .extra("len", len.to_string())
        .extra("volume_m3", volume.to_string())
        .extra("date", date_str)
        .extra("mic", "CRC")
        .raw(&frame[..len + 3])]
}

// ---------------------------------------------------------------------------
// arad_ms_meter.c — Arad/Master Meter Dialog3G water meter
//
// FSK_PULSE_MANCHESTER_ZEROBIT; the slicer has already Manchester-decoded the
// row, so the sync word and the payload are read straight out of it. The frame
// is inverted before extraction, as upstream does.
// ---------------------------------------------------------------------------

const ARAD_LFSR_MASK: u64 = 0x00ff_ffff_ffff;
const ARAD_LFSR_KEY: u64 = 0x30_3788_9dd8;
const ARAD_LFSR_GEN39: u64 = 0x00_0140_13f8;
const ARAD_LFSR_GEN31: u64 = 0x20_1080_d890;
const ARAD_LFSR_GEN23: u64 = 0x00_018f_36c8;

fn arad_lfsr_roll(key: u64) -> u64 {
    let mut next = (key << 1) & ARAD_LFSR_MASK;
    if key & (1u64 << 39) != 0 {
        next ^= ARAD_LFSR_GEN39;
    }
    if key & (1u64 << 31) != 0 {
        next ^= ARAD_LFSR_GEN31;
    }
    if key & (1u64 << 23) != 0 {
        next ^= ARAD_LFSR_GEN23;
    }
    next
}

/// The per-bit checksum keys, index 0 being the first payload bit.
fn arad_keys() -> [u64; 88] {
    let mut keys = [0u64; 88];
    let mut key = ARAD_LFSR_KEY;
    for slot in keys.iter_mut().rev() {
        *slot = key;
        key = arad_lfsr_roll(key);
    }
    keys
}

fn arad_checksum(keys: &[u64; 88], b: &[u8]) -> u64 {
    let mut sum = 0u64;
    for n in 0..11 {
        for i in 0..8 {
            if (b[n] >> (7 - i)) & 1 != 0 {
                sum ^= keys[n * 8 + i];
            }
        }
    }
    sum
}

fn arad_flip_payload_bit(b: &mut [u8], bit_index: usize) {
    b[bit_index / 8] ^= 1u8 << (7 - bit_index % 8);
}

/// Correct up to three payload bit errors from the checksum syndrome.
fn arad_correct_bits(keys: &[u64; 88], b: &mut [u8], syndrome: u64) -> i32 {
    for i in 0..88 {
        if keys[i] == syndrome {
            arad_flip_payload_bit(b, i);
            return 1;
        }
    }
    for i in 0..88 {
        for j in i + 1..88 {
            if (keys[i] ^ keys[j]) == syndrome {
                arad_flip_payload_bit(b, i);
                arad_flip_payload_bit(b, j);
                return 2;
            }
        }
    }
    for i in 0..88 {
        for j in i + 1..88 {
            let x = keys[i] ^ keys[j];
            for k in j + 1..88 {
                if (x ^ keys[k]) == syndrome {
                    arad_flip_payload_bit(b, i);
                    arad_flip_payload_bit(b, j);
                    arad_flip_payload_bit(b, k);
                    return 3;
                }
            }
        }
    }
    -1
}

fn arad_unit_str(unit: u8) -> &'static str {
    match unit {
        1 => "l",
        2 => "cu ft",
        3 => "gal",
        _ => "m3",
    }
}

/// Arad/Master Meter Dialog3G water utility meter (FSK_PULSE_MANCHESTER_ZEROBIT).
pub fn arad_ms_meter(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let row_bits = row.bits;
    if row_bits < 18 * 8 {
        return Vec::new();
    }

    const SYNC4: [u8; 4] = [0xf5, 0x13, 0x85, 0x37];
    let Some(match_pos) = row.find_pattern(&SYNC4, 32) else {
        return Vec::new();
    };
    if match_pos + 32 > row_bits {
        return Vec::new();
    }

    let uid_start = match_pos.saturating_sub(16);
    let payload_start = match_pos + 32;
    if payload_start + 128 > row_bits {
        return Vec::new();
    }
    let uid_bits = (payload_start - uid_start).min(7 * 8);

    // The whole row is inverted before the uid and payload are extracted.
    let mut inv = row.clone();
    inv.invert();

    let uid_str = hex_bits(&inv, uid_start, uid_bits);
    let mut b = get_bytes(&inv, payload_start, 16);

    let xor_raw = (u64::from(b[11]) << 32)
        | (u64::from(b[12]) << 24)
        | (u64::from(b[13]) << 16)
        | (u64::from(b[14]) << 8)
        | u64::from(b[15]);

    let keys = arad_keys();
    let xor_cal = arad_checksum(&keys, &b);
    let mut corrections = 0i32;
    if xor_raw != xor_cal {
        corrections = arad_correct_bits(&keys, &mut b, xor_raw ^ xor_cal);
        if corrections < 0 {
            return Vec::new();
        }
    }

    let leaking = (b[0] & 0x20) >> 5;
    let serno = u32::from(b[1]) | (u32::from(b[2]) << 8) | (u32::from(b[3]) << 16);
    let sn_sufx = b[4];
    let flags1 = b[5];
    let wreadraw = u32::from(b[6]) | (u32::from(b[7]) << 8) | (u32::from(b[8]) << 16);
    let flags2 = b[10];

    // Defaults from the decoder's context, before user overrides (there are
    // none in the native registry): gear 0.1, unit m3.
    let mut scale = 0.1f64;
    let mut unit = 0u8;
    if sn_sufx == 0x00 && (flags1 == 0x00 || flags1 == 0x40) {
        scale = 0.01;
        unit = 0; // m3
    } else if sn_sufx == 0x27 && flags1 == 0x00 {
        scale = 0.1;
        unit = 3; // US gallon
    }

    let volume = f64::from(wreadraw) * scale;
    let sernoout = format!("{serno:08}-{sn_sufx:02x}");

    vec![make("AradMsMeter-Dialog3G")
        .device(sernoout)
        .extra("uid", uid_str)
        .extra("leaking", leaking.to_string())
        .extra("flags1", format!("{flags1:02x}"))
        .extra("gear", scale.to_string())
        .extra("volume", volume.to_string())
        .extra("unit", arad_unit_str(unit))
        .extra("flags2", format!("{flags2:02x}"))
        .extra("corrections", corrections.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// badger_orion_endpoint.c — Orion water endpoint (FSK_PULSE_PCM)
// ---------------------------------------------------------------------------

/// The endpoint model is inferred from the serial-number range.
fn orion_endpoint_model(id: u32) -> &'static str {
    match id {
        30_000_000..=59_999_999 => "ME or SE",
        60_000_000..=69_999_999 => "Mobile M",
        70_000_000..=89_999_999 => "Classic (CE)",
        110_000_000..=119_999_999 => "LTE",
        120_000_000..=129_999_999 => "LTE-M or LTE-MS",
        130_000_000..=139_999_999 => "C or CS",
        140_000_000..=148_999_999 => "HLA",
        149_000_000..=149_999_999 => "HLC",
        150_000_000..=159_999_999 => "HLB",
        160_000_000..=169_999_999 => "HLD",
        170_000_000..=179_999_999 => "HLFX",
        180_000_000..=189_999_999 => "HLG",
        _ => "Unknown Model",
    }
}

fn orion_endpoint_common(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xaa, 0xec, 0x62, 0xec, 0x62];

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let msg_len = row.bits;
    if !(232..=290).contains(&msg_len) {
        return Vec::new();
    }

    let Some(found) = row.find_pattern(&PREAMBLE, 48) else {
        return Vec::new();
    };
    let offset = found + 48;
    if msg_len < offset + 184 {
        return Vec::new();
    }

    let mut b = get_bytes(row, offset, 23);
    for (i, byte) in b.iter_mut().enumerate() {
        *byte ^= IBM_WHITEN_KEY[i];
    }

    // CRC-16/IBM over the full 23 bytes, including the trailing CRC.
    if crc16(0x8005, 0xffff, &b) != 0 {
        return Vec::new();
    }

    let id = (u32::from(b[8]) << 24)
        | (u32::from(b[7]) << 16)
        | (u32::from(b[6]) << 8)
        | u32::from(b[5]);
    let flags_1 = (u32::from(b[9]) << 16) | (u32::from(b[10]) << 8) | u32::from(b[11]);
    let leaking = (b[10] & 0x20) >> 5;
    let reading_raw = (u32::from(b[15]) << 24)
        | (u32::from(b[14]) << 16)
        | (u32::from(b[13]) << 8)
        | u32::from(b[12]);
    let daily_raw = (u32::from(b[19]) << 24)
        | (u32::from(b[18]) << 16)
        | (u32::from(b[17]) << 8)
        | u32::from(b[16]);
    let flags_2 = b[20];

    let mut d = make("Orion-Endpoint")
        .device(id.to_string())
        .extra("endpoint_model", orion_endpoint_model(id))
        .extra("leaking", leaking.to_string())
        .extra("reading", reading_raw.to_string());
    if daily_raw != 0 {
        d = d.extra("daily_reading", daily_raw.to_string());
    }
    vec![d
        .extra("flags_1", format!("{flags_1:06x}"))
        .extra("flags_2", format!("{flags_2:02x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

/// Orion Endpoint GIF2014W-OSE (FSK_PULSE_PCM 10 us).
pub fn orion_endpoint(bb: &BitBuffer) -> Vec<Decoded> {
    orion_endpoint_common(bb)
}

/// Orion Endpoint GIF2020OCECNA (FSK_PULSE_PCM 5 us).
pub fn orion_endpoint_2020(bb: &BitBuffer) -> Vec<Decoded> {
    orion_endpoint_common(bb)
}

// ---------------------------------------------------------------------------
// badger_water.c — Badger ORION water meter (FSK_PULSE_PCM, 3-of-6 coded)
// ---------------------------------------------------------------------------

fn badger_decode_3of6(byte: u8) -> u8 {
    match byte {
        22 => 0x0,
        13 => 0x1,
        14 => 0x2,
        11 => 0x3,
        28 => 0x4,
        25 => 0x5,
        26 => 0x6,
        19 => 0x7,
        44 => 0x8,
        37 => 0x9,
        38 => 0xA,
        35 => 0xB,
        52 => 0xC,
        49 => 0xD,
        50 => 0xE,
        41 => 0xF,
        _ => 0xFF,
    }
}

/// Badger ORION water meter (FSK_PULSE_PCM).
pub fn badger_orion(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 2] = [0x54, 0x3D];
    const DATA_BYTES: usize = 10;

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 16 + 12 * DATA_BYTES || row.bits > 128 + 16 + 12 * DATA_BYTES + 96 {
        return Vec::new();
    }

    let Some(found) = row.find_pattern(&PREAMBLE, 16) else {
        return Vec::new();
    };
    if found + 12 * DATA_BYTES >= row.bits {
        return Vec::new();
    }
    let bit_offset = found + 16;

    let mut data_in = [0u8; DATA_BYTES];
    for (n, slot) in data_in.iter_mut().enumerate() {
        let hi = badger_decode_3of6(get_byte(row, n * 12 + bit_offset) >> 2);
        let lo = badger_decode_3of6(get_byte(row, n * 12 + bit_offset + 6) >> 2);
        if hi | lo > 15 {
            // Upstream's `badger_decode_3of6_buffer()` returns 1 here but the
            // caller compares the result with `< 0`, so the error is never
            // observed; the remaining bytes stay zero and the CRC rejects.
            break;
        }
        *slot = (hi << 4) | lo;
    }

    let crc_read = (u16::from(data_in[8]) << 8) | u16::from(data_in[9]);
    let crc_calc = !crc16(0x3d65, 0x0000, &data_in[..8]);
    if crc_calc != crc_read {
        return Vec::new();
    }

    let device_id =
        u32::from(data_in[0]) | (u32::from(data_in[1]) << 8) | (u32::from(data_in[2]) << 16);
    let flags_1 = data_in[3];
    let volume = u32::from(data_in[4]) | (u32::from(data_in[5]) << 8) | (u32::from(data_in[6]) << 16);
    let flags_2 = data_in[7];

    vec![make("Badger-ORION")
        .device(device_id.to_string())
        .extra("flags_1", flags_1.to_string())
        .extra("volume_gal", volume.to_string())
        .extra("flags_2", flags_2.to_string())
        .extra("mic", "CRC")
        .raw(&data_in)]
}

// ---------------------------------------------------------------------------
// ec3k.c — Voltcraft EnergyCount 3000 / RT-110 (FSK_PULSE_PCM, NRZI + HDLC)
//
// The HDLC framing (bit stuffing, 0x7e flags), NRZI decoding and the 17/12-bit
// descrambler are implemented locally on the sliced row, exactly as upstream
// walks `bitbuffer->bb[0]`.
// ---------------------------------------------------------------------------

const EC3K_PACKET_BYTES: usize = 41;

#[derive(Default)]
struct Ec3kCtx {
    packetpos: usize,
    packet: bool,
    onecount: u16,
    recbyte: u8,
    recpos: u16,
}

fn ec3k_symbol_at(row: &BitRow, bit: i64) -> u8 {
    let get = |at: i64| -> u8 {
        if at < 0 {
            0
        } else {
            row.get_bit(at as usize)
        }
    };
    let bit0 = get(bit - 1);
    let bit1 = get(bit);
    u8::from(bit0 == bit1)
}

fn ec3k_descrambled_symbol_at(row: &BitRow, bit: i64) -> u8 {
    let mut out = ec3k_symbol_at(row, bit);
    if bit > 17 {
        out ^= ec3k_symbol_at(row, bit - 17);
    }
    if bit > 12 {
        out ^= ec3k_symbol_at(row, bit - 12);
    }
    out
}

/// Maximum 8 nibbles (32 bits), MSB nibble first.
fn ec3k_unpack_nibbles(buf: &[u8], start_nibble: usize, num_nibbles: usize) -> u32 {
    let mut val = 0u32;
    for i in 0..num_nibbles {
        let n = start_nibble + i;
        val = (val << 4) | u32::from((buf[n / 2] >> ((1 - (n & 1)) * 4)) & 0x0F);
    }
    val
}

fn ec3k_extract_fields(packet: &[u8]) -> Option<Decoded> {
    let id = ec3k_unpack_nibbles(packet, 1, 4) as u16;
    let time_total_low = ec3k_unpack_nibbles(packet, 5, 4) as u16;
    let pad_1 = ec3k_unpack_nibbles(packet, 9, 4) as u16;
    let time_on_low = ec3k_unpack_nibbles(packet, 13, 4) as u16;
    let pad_2 = ec3k_unpack_nibbles(packet, 17, 7);
    let energy_low = ec3k_unpack_nibbles(packet, 24, 7);
    let power_current = f64::from(ec3k_unpack_nibbles(packet, 31, 4)) / 10.0;
    let power_max = f64::from(ec3k_unpack_nibbles(packet, 35, 4)) / 10.0;
    let energy2 = ec3k_unpack_nibbles(packet, 39, 6);
    let time_total_high = ec3k_unpack_nibbles(packet, 59, 3) as u16;
    let pad_3 = ec3k_unpack_nibbles(packet, 62, 5);
    let energy_high = u64::from(ec3k_unpack_nibbles(packet, 67, 4)) << 28;
    let time_on_high = ec3k_unpack_nibbles(packet, 71, 3) as u16;
    let reset_counter = ec3k_unpack_nibbles(packet, 74, 2) as u8;
    let flags = ec3k_unpack_nibbles(packet, 76, 1) as u8;
    let pad_4 = ec3k_unpack_nibbles(packet, 77, 1) as u8;
    let received_crc = 0xffffu16
        ^ ((ec3k_unpack_nibbles(packet, 78, 2) | (ec3k_unpack_nibbles(packet, 80, 2) << 8)) as u16);
    let calculated_crc = crc16le(0x8408, 0xffff, &packet[..EC3K_PACKET_BYTES - 2]);

    let energy_ws = energy_high | u64::from(energy_low);
    let energy_kwh = energy_ws as f64 / (1000.0 * 3600.0);
    let energy2_kwh = f64::from(energy2) / (1000.0 * 3600.0);
    let time_total = u32::from(time_total_low) | (u32::from(time_total_high) << 16);
    let time_on = u32::from(time_on_low) | (u32::from(time_on_high) << 16);

    if pad_1 != 0 || pad_2 != 0 || pad_3 != 0 || pad_4 != 0 {
        return None;
    }
    if calculated_crc != received_crc {
        return None;
    }

    Some(
        make("Voltcraft-EC3k")
            .device(format!("{id:04x}"))
            .reading(IsmQuantity::PowerW, power_current)
            .reading(IsmQuantity::EnergyKwh, energy_kwh)
            .extra("energy2_kWh", energy2_kwh.to_string())
            .extra("time_total", time_total.to_string())
            .extra("time_on", time_on.to_string())
            .extra("power_max", power_max.to_string())
            .extra("reset_counter", reset_counter.to_string())
            .extra("flags", flags.to_string())
            .extra("mic", "CRC")
            .raw(packet),
    )
}

/// Voltcraft EnergyCount 3000 (ec3k) energy monitor (FSK_PULSE_PCM).
pub fn ec3k(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 90 {
        return Vec::new();
    }

    let mut packet = [0u8; EC3K_PACKET_BYTES];
    let mut ctx = Ec3kCtx::default();

    for pos in 17..row.bits {
        let out = ec3k_descrambled_symbol_at(row, pos as i64);
        if out != 0 {
            if ctx.onecount < 6 && ctx.packetpos < EC3K_PACKET_BYTES {
                ctx.onecount += 1;
                ctx.recbyte = (ctx.recbyte >> 1) | 0x80;
                ctx.recpos += 1;
                if ctx.recpos == 8 && ctx.packet {
                    ctx.recpos = 0;
                    packet[ctx.packetpos] = ctx.recbyte;
                    ctx.packetpos += 1;
                }
            } else {
                ctx = Ec3kCtx::default();
            }
        } else {
            if ctx.onecount < 5 && ctx.packetpos < EC3K_PACKET_BYTES {
                // Normal zero bit.
                ctx.recbyte >>= 1;
                ctx.recpos += 1;
                if ctx.recpos == 8 && ctx.packet {
                    ctx.recpos = 0;
                    packet[ctx.packetpos] = ctx.recbyte;
                    ctx.packetpos += 1;
                }
            } else if ctx.onecount == 5 {
                // Bit unstuffing: a zero after five ones is skipped.
            } else if ctx.onecount == 6 {
                // Start/end flag: six ones surrounded by zero (0x7e).
                ctx.packet = !ctx.packet;
                ctx.packetpos = 0;
                ctx.recpos = 0;
            } else {
                ctx = Ec3kCtx::default();
            }
            ctx.onecount = 0;
        }

        if ctx.packetpos >= EC3K_PACKET_BYTES {
            if let Some(d) = ec3k_extract_fields(&packet) {
                return vec![d];
            }
            ctx = Ec3kCtx::default();
        }
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// efergy_e2_classic.c — Efergy e2 classic (FSK_PULSE_PWM)
// ---------------------------------------------------------------------------

/// Efergy e2 classic electricity meter (FSK_PULSE_PWM 64/136 us).
pub fn efergy_e2_classic(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let num_bits = row.bits;
    if !(64..=65).contains(&num_bits) {
        return Vec::new();
    }

    let mut b = row_bytes(row, 8);
    // The data always starts with 0000, or 1111 when pulses and gaps are mixed
    // up. Real captures are already aligned, so reject anything else.
    if (b[0] & 0xf0) != 0xf0 && (b[0] & 0xf0) != 0x00 {
        return Vec::new();
    }
    if b[0] & 0xf0 != 0 {
        for byte in b.iter_mut() {
            *byte = !*byte;
        }
    }

    let zero_count = b.iter().filter(|v| **v == 0).count();
    if zero_count > 5 {
        return Vec::new();
    }

    let checksum = add_bytes(&b[..7]);
    if checksum == 0 {
        return Vec::new();
    }
    if (checksum & 0xff) != u32::from(b[7]) {
        return Vec::new();
    }

    let address = (u16::from(b[2]) << 8) | u16::from(b[1]);
    let learn = (b[3] & 0x80) >> 7;
    let interval = (((b[3] & 0x30) >> 4) + 1) * 6;
    let battery = (b[3] & 0x40) >> 6;
    let fact = -i32::from(b[6] as i8) + 15;
    if !(7..=23).contains(&fact) {
        return Vec::new();
    }
    let current_adc = f64::from((u16::from(b[4]) << 8) | u16::from(b[5])) / f64::from(1u32 << fact);

    vec![make("Efergy-e2CT")
        .device(address.to_string())
        .extra("battery_ok", u8::from(battery != 0).to_string())
        .reading(IsmQuantity::CurrentA, current_adc)
        .extra("interval", interval.to_string())
        .extra("learn", if learn != 0 { "YES" } else { "NO" })
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// efergy_optical.c — Efergy IR Optical (FSK_PULSE_PWM)
// ---------------------------------------------------------------------------

/// Efergy IR Optical energy meter (FSK_PULSE_PWM 64/136 us).
pub fn efergy_optical(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut num_bits = row.bits;
    if !(96..=100).contains(&num_bits) {
        return Vec::new();
    }

    // The bit buffer is not always aligned to the transmitted data; shift the
    // row left until it starts with 0000 (or 1111 when pulses/gaps are mixed).
    let mut bytes = row_bytes(row, num_bits.div_ceil(8) + 1);
    while (bytes[0] & 0xf0) != 0xf0 && (bytes[0] & 0xf0) != 0x00 {
        num_bits -= 1;
        if num_bits < 96 {
            return Vec::new();
        }
        let n = num_bits.div_ceil(8);
        for i in 0..n {
            bytes[i] = (bytes[i] << 1) | ((bytes[i + 1] & 0x80) >> 7);
        }
    }

    if bytes[0] & 0xf0 != 0 {
        for byte in bytes.iter_mut().take(12) {
            *byte = !*byte;
        }
    }

    if bytes[8] == 0 && bytes[9] == 0 && bytes[10] == 0 && bytes[11] == 0 {
        return Vec::new();
    }

    let csum1 = (u16::from(bytes[10]) << 8) | u16::from(bytes[11]);
    if crc16(0x1021, 0x0000, &bytes[..10]) != csum1 {
        return Vec::new();
    }

    let id = (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]);
    let seconds = f64::from(((bytes[3] & 0x30) >> 4) + 1) * 30.0;
    let pulsecount = bytes[8];

    // Upstream reports one reading per assumed impulse-per-kWh value.
    let mut out = Vec::new();
    for imp_kwh in [4000u32, 3200, 2000, 1000, 500] {
        let energy = (f64::from(pulsecount) / f64::from(imp_kwh)) * (3600.0 / seconds);
        out.push(
            make("Efergy-Optical")
                .device(id.to_string())
                .extra("pulses", imp_kwh.to_string())
                .extra("pulsecount", pulsecount.to_string())
                .reading(IsmQuantity::EnergyKwh, energy)
                .extra("mic", "CRC")
                .raw(&bytes[..12]),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// elster_power_meter.c — Elster/Honeywell R2S/REXU, type-1 frames
// ---------------------------------------------------------------------------

const ELSTER_MIN_LEN: usize = 9;
const ELSTER_MAX_LEN: usize = 200;

/// Elster/Honeywell R2S/REXU power meter (FSK_PULSE_MANCHESTER_ZEROBIT).
pub fn elster_power_meter(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let row_bits = row.bits;
    if row_bits < (ELSTER_MIN_LEN + 2) * 8 {
        return Vec::new();
    }

    let mut buf = [0u8; ELSTER_MAX_LEN + 2];
    let mut len = 0usize;
    let mut found = false;

    let mut pos = 0usize;
    while pos + (ELSTER_MIN_LEN + 2) * 8 <= row_bits {
        let cand_len = usize::from(get_byte(row, pos) ^ 0x55);
        if cand_len < ELSTER_MIN_LEN || cand_len > ELSTER_MAX_LEN {
            pos += 1;
            continue;
        }
        if pos + (cand_len + 2) * 8 > row_bits {
            pos += 1;
            continue;
        }

        for (i, byte) in buf.iter_mut().enumerate().take(cand_len + 2) {
            *byte = get_byte(row, pos + i * 8) ^ 0x55;
        }

        // CRC-16/X-25, transmitted low byte first, over LEN through DATA.
        let chk = crc16le(0x8408, 0xffff, &buf[..cand_len]) ^ 0xffff;
        let chk_recv = u16::from(buf[cand_len]) | (u16::from(buf[cand_len + 1]) << 8);
        if chk == chk_recv {
            found = true;
            len = cand_len;
            break;
        }
        pos += 1;
    }

    if !found {
        return Vec::new();
    }

    let flags = buf[1];
    let src = (u32::from(buf[2]) << 24)
        | (u32::from(buf[3]) << 16)
        | (u32::from(buf[4]) << 8)
        | u32::from(buf[5]);
    let dst = (u32::from(buf[6]) << 24)
        | (u32::from(buf[7]) << 16)
        | (u32::from(buf[8]) << 8)
        | u32::from(buf[9]);

    let is_beacon = len == 40 && flags == 0x08 && dst == 0;
    let data_raw = hex_lower(&buf[10..len]);

    let mut has_hourly = false;
    let mut ctr = 0u8;
    let mut cur_hour = 0u16;
    let mut last_hour = 0u16;
    let mut hourly = String::new();
    let mut has_reading = false;
    let mut meter_kwh = 0.0f64;

    // Optional hourly-usage sub-command, only sent by plain meter reports.
    if (src & 0x8000_0000) == 0 && len > 16 {
        let cmd_start = 15usize;
        let cmd_len = usize::from(buf[1 + cmd_start]);
        if cmd_len == 0x33 && len >= cmd_start + 1 + cmd_len + 1 {
            let cmd = &buf[1 + cmd_start + 1..];
            let cmd_id = cmd[1];
            if cmd_id == 0xce && cmd_len >= 10 {
                ctr = cmd[2];
                cur_hour = (u16::from(cmd[5]) << 8) | u16::from(cmd[6]);
                last_hour = (u16::from(cmd[7]) << 8) | u16::from(cmd[8]);
                let mut n_hours = usize::from(cmd[9]);
                if n_hours > 17 {
                    n_hours = 17;
                }
                has_hourly = true;

                let mut readings = Vec::new();
                for h in 0..n_hours {
                    if cmd_len < 10 + 2 * (h + 1) {
                        break;
                    }
                    let raw = (u16::from(cmd[10 + 2 * h]) << 8) | u16::from(cmd[10 + 2 * h + 1]);
                    readings.push(format!("{:.2}", f64::from(raw) * 0.01));
                }
                hourly = readings.join(",");
            }
            if cmd_id == 0xce && cmd_len >= 47 {
                let reading_raw = (u32::from(cmd[44]) << 16)
                    | (u32::from(cmd[45]) << 8)
                    | u32::from(cmd[46]);
                meter_kwh = f64::from(reading_raw);
                has_reading = true;
            }
        }
    }

    let mut d = make("Elster-PowerMeter")
        .device(src.to_string())
        .extra("dst", dst.to_string())
        .extra("flags", format!("{flags:02x}"));
    if is_beacon {
        d = d.extra("frame_type", "beacon");
    }
    if has_hourly {
        d = d
            .extra("ctr", ctr.to_string())
            .extra("cur_hour", cur_hour.to_string())
            .extra("last_hour", last_hour.to_string())
            .extra("hourly_kWh", hourly);
    }
    if has_reading {
        d = d.reading(IsmQuantity::EnergyKwh, meter_kwh);
    }
    vec![d
        .extra("data_raw", data_raw)
        .extra("mic", "CRC")
        .raw(&buf[..len + 2])]
}

// ---------------------------------------------------------------------------
// elster_power_meter.c — Elster/Honeywell R2S/REXU, type-2 frames
// ---------------------------------------------------------------------------

const ELSTER2_MIN_LEN: usize = 12;
const ELSTER2_MAX_LEN: usize = 200;
const ELSTER2_NBR_MAX: usize = 8;

/// Elster/Honeywell R2S/REXU power meter, type-2 frames (FSK_PULSE_PCM).
pub fn elster_power_meter2(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let row_bits = row.bits;
    if row_bits < (ELSTER2_MIN_LEN + 2) * 8 {
        return Vec::new();
    }

    let mut buf = [0u8; ELSTER2_MAX_LEN + 2];
    let mut len = 0usize;
    let mut found = false;

    let mut pos = 0usize;
    while pos + (ELSTER2_MIN_LEN + 2) * 8 <= row_bits {
        let len_hi = usize::from(get_byte(row, pos) ^ 0xaa);
        let len_lo = usize::from(get_byte(row, pos + 8) ^ 0xaa);
        let cand_len = (len_hi << 8) | len_lo;
        if cand_len < ELSTER2_MIN_LEN || cand_len > ELSTER2_MAX_LEN {
            pos += 1;
            continue;
        }
        if pos + (cand_len + 2) * 8 > row_bits {
            pos += 1;
            continue;
        }

        for (i, byte) in buf.iter_mut().enumerate().take(cand_len + 2) {
            *byte = get_byte(row, pos + i * 8) ^ 0xaa;
        }

        // The CRC covers the 16-bit LEN value itself.
        let chk = crc16le(0x8408, 0xffff, &buf[..cand_len]) ^ 0xffff;
        let chk_recv = u16::from(buf[cand_len]) | (u16::from(buf[cand_len + 1]) << 8);
        if chk == chk_recv {
            found = true;
            len = cand_len;
            break;
        }
        pos += 1;
    }

    if !found {
        return Vec::new();
    }

    let src = (u32::from(buf[3]) << 24)
        | (u32::from(buf[4]) << 16)
        | (u32::from(buf[5]) << 8)
        | u32::from(buf[6]);
    let dst = (u32::from(buf[7]) << 24)
        | (u32::from(buf[8]) << 16)
        | (u32::from(buf[9]) << 8)
        | u32::from(buf[10]);

    let is_mesh = (src & 0x8000_0000) != 0;
    let msg: Option<u8> = if !is_mesh && len > 16 {
        Some(buf[16])
    } else {
        None
    };

    let mut nbr_ids = String::new();
    if matches!(msg, Some(0x57) | Some(0x7f)) && len > 30 {
        let n = usize::from(buf[28]);
        let rec_start = if msg == Some(0x57) { 30 } else { 29 };
        if n > 0 && n <= ELSTER2_NBR_MAX && rec_start + n * 20 <= len {
            let mut ids = Vec::new();
            for i in 0..n {
                let nbr = &buf[rec_start + i * 20..];
                ids.push(format!("{:02x}{:02x}{:02x}{:02x}", nbr[0], nbr[1], nbr[2], nbr[3]));
            }
            nbr_ids = ids.join(",");
        }
    }

    let data_raw = hex_lower(&buf[12..len]);

    let mut d = make("Elster-PowerMeter2")
        .device(src.to_string())
        .extra("dst", dst.to_string())
        .extra("mesh", u8::from(is_mesh).to_string());
    if let Some(m) = msg {
        d = d.extra("msg", format!("{m:02x}"));
    }
    if !nbr_ids.is_empty() {
        d = d.extra("nbr_ids", nbr_ids);
    }
    vec![d
        .extra("data_raw", data_raw)
        .extra("mic", "CRC")
        .raw(&buf[..len + 2])]
}

// ---------------------------------------------------------------------------
// emontx.c — OpenEnergyMonitor emonTx (FSK_PULSE_PCM, JeeLib RF12 packet)
// ---------------------------------------------------------------------------

/// emonTx OpenEnergyMonitor sensor (FSK_PULSE_PCM).
pub fn emontx(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0xaa, 0xaa];
    const PKT_HDR: [u8; 3] = [0x2d, 0xd2, 0x00];
    const PKT_HDR_INVERTED: [u8; 3] = [0xd2, 0x2d, 0xc0];
    const PKT_BYTES: usize = 33; // sizeof(struct emontx)

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut search = 0usize;

    loop {
        let Some(found) = find_pattern_from(row, &PREAMBLE, 22, search) else {
            break;
        };
        let mut bitpos = found + 22;

        // Eat additional 101010 sequences (noise that matches the preamble).
        while find_pattern_from(row, &[0xaa], 2, bitpos) == Some(bitpos) {
            bitpos += 2;
        }

        // RFM69 drops the zero bit before the 0x2d SYN byte.
        bitpos -= 1;
        // The next search starts where this packet's header search started.
        search = bitpos;

        let mut inverted = false;
        let mut pkt_pos = find_pattern_from(row, &PKT_HDR, 11, bitpos).unwrap_or(row.bits);
        if pkt_pos > bitpos + 5 {
            pkt_pos =
                find_pattern_from(row, &PKT_HDR_INVERTED, 11, bitpos).unwrap_or(row.bits);
            if pkt_pos > bitpos + 5 {
                continue;
            }
            inverted = true;
        }

        if pkt_pos + PKT_BYTES * 8 > row.bits {
            break;
        }

        let mut pkt = get_bytes(row, pkt_pos, PKT_BYTES);
        if inverted {
            for byte in pkt.iter_mut() {
                *byte ^= 0xff;
            }
        }
        if pkt[3] != 0x1a || pkt[32] != 0xaa {
            continue;
        }

        // CRC over `group` (offset 1) for 0x1d bytes, low byte first.
        let crc = crc16le(0xa001, 0xffff, &pkt[1..1 + 0x1d]);

        let mut words = [0u16; 14];
        for (i, word) in words.iter_mut().enumerate() {
            *word = u16::from(pkt[4 + i * 2]) | (u16::from(pkt[5 + i * 2]) << 8);
        }
        if crc != words[13] {
            continue;
        }

        let vrms = f64::from(words[4]) / 100.0;

        let mut d = make("emonTx-Energy")
            .device(format!("{:02x}", pkt[2] & 0x1f))
            .extra("ct1", (words[0] as i16).to_string())
            .extra("ct2", (words[1] as i16).to_string())
            .extra("ct3", (words[2] as i16).to_string())
            .extra("ct4", (words[3] as i16).to_string())
            .reading(IsmQuantity::VoltageV, vrms)
            .extra(
                "pulse",
                (u32::from(words[11]) | (u32::from(words[12]) << 16)).to_string(),
            );
        for (n, word) in words[5..11].iter().enumerate() {
            if *word != 3000 {
                d = d.reading(IsmQuantity::TempC, f64::from(*word) * 0.1);
                d = d.extra(&format!("temp{}_C", n + 1), (f64::from(*word) * 0.1).to_string());
            }
        }
        out.push(d.extra("mic", "CRC").raw(&pkt));
    }

    out
}

// ---------------------------------------------------------------------------
// ert_idm.c — ERT Interval Data Message (IDM) and NetIDM
// ---------------------------------------------------------------------------

const IDM_PACKET_BYTES: usize = 92;
const IDM_PACKET_BITLEN: usize = 720;

fn ert_meter_type_name(ert_type: u8) -> &'static str {
    match ert_type & 0x0f {
        4 | 5 | 7 | 8 => "Electric",
        0 | 1 | 2 | 9 | 12 => "Gas",
        3 | 11 | 13 => "Water",
        _ => "unknown",
    }
}

/// Common sync search, extraction and packet CRC for IDM/NetIDM.
fn ert_idm_frame(row: &BitRow) -> Option<(usize, Vec<u8>)> {
    if row.bits < IDM_PACKET_BITLEN {
        return None;
    }
    let sync_index = row.find_pattern(&[0x16, 0xa3, 0x1c], 24)?;
    if sync_index >= row.bits {
        return None;
    }
    if row.bits - sync_index < IDM_PACKET_BITLEN {
        return None;
    }

    let b = get_bytes(row, sync_index, IDM_PACKET_BYTES);
    let packet_crc = (u16::from(b[88]) << 8) | u16::from(b[89]);
    if crc16(0x1021, 0xd895, &b[2..88]) != packet_crc {
        return None;
    }
    Some((sync_index, b))
}

/// ERT Interval Data Message (IDM).
pub fn ert_idm(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some((sync_index, b)) = ert_idm_frame(row) else {
        return Vec::new();
    };

    let packet_type_id = b[2];
    let packet_length = b[3];
    let application_version = b[5];
    let ert_type = b[6];
    let ert_serial = (u32::from(b[7]) << 24)
        | (u32::from(b[8]) << 16)
        | (u32::from(b[9]) << 8)
        | u32::from(b[10]);
    let consumption_interval = b[11];
    let module_state = b[12];
    let tamper = hex_upper_prefix(&b[13..19]);
    let asynchronous = (u16::from(b[19]) << 8) | u16::from(b[20]);
    let power_outage = hex_upper_prefix(&b[21..27]);
    let last_consumption = (u32::from(b[27]) << 24)
        | (u32::from(b[28]) << 16)
        | (u32::from(b[29]) << 8)
        | u32::from(b[30]);

    // 47 intervals of 9-bit unsigned integers, read from the frame bits.
    let mut intervals = Vec::with_capacity(47);
    let mut pos = sync_index + 31 * 8;
    for _ in 0..47 {
        intervals.push(get_bits(row, pos, 9));
        pos += 9;
    }
    let intervals_str = intervals
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let transmit_time_offset = (u16::from(b[84]) << 8) | u16::from(b[85]);
    let meter_id_crc = (u16::from(b[86]) << 8) | u16::from(b[87]);
    let packet_crc = (u16::from(b[88]) << 8) | u16::from(b[89]);

    vec![make("IDM")
        .device(ert_serial.to_string())
        .extra("PacketTypeID", format!("0x{packet_type_id:02X}"))
        .extra("PacketLength", packet_length.to_string())
        .extra("ApplicationVersion", application_version.to_string())
        .extra("ERTType", format!("0x{ert_type:02X}"))
        .extra("ERTSerialNumber", ert_serial.to_string())
        .extra("ConsumptionIntervalCount", consumption_interval.to_string())
        .extra("ModuleProgrammingState", format!("0x{module_state:02X}"))
        .extra("TamperCounters", tamper)
        .extra("AsynchronousCounters", format!("0x{asynchronous:02X}"))
        .extra("PowerOutageFlags", power_outage)
        .extra("LastConsumptionCount", last_consumption.to_string())
        .extra("DifferentialConsumptionIntervals", intervals_str)
        .extra("TransmitTimeOffset", transmit_time_offset.to_string())
        .extra("MeterIdCRC", format!("0x{meter_id_crc:04X}"))
        .extra("PacketCRC", format!("0x{packet_crc:04X}"))
        .extra("MeterType", ert_meter_type_name(ert_type))
        .extra("mic", "CRC")
        .raw(&b)]
}

/// ERT Interval Data Message (IDM) for Net Meters.
pub fn ert_netidm(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some((sync_index, b)) = ert_idm_frame(row) else {
        return Vec::new();
    };

    let packet_type_id = b[2];
    let packet_length = b[3];
    let application_version = b[5];
    let ert_type = b[6];
    let ert_serial = (u32::from(b[7]) << 24)
        | (u32::from(b[8]) << 16)
        | (u32::from(b[9]) << 8)
        | u32::from(b[10]);
    let consumption_interval = b[11];
    let module_state = b[12];
    let tamper = hex_upper_prefix(&b[13..19]);
    let unknown_1 = hex_upper_prefix(&b[19..26]);
    let last_generation =
        (u32::from(b[26]) << 16) | (u32::from(b[27]) << 8) | u32::from(b[28]);
    let unknown_2 = hex_upper_prefix(&b[29..32]);
    let last_consumption = (u32::from(b[32]) << 24)
        | (u32::from(b[33]) << 16)
        | (u32::from(b[34]) << 8)
        | u32::from(b[35]);

    // 27 intervals of 14-bit unsigned integers.
    let mut intervals = Vec::with_capacity(27);
    let mut pos = sync_index + 36 * 8;
    for _ in 0..27 {
        intervals.push(get_bits(row, pos, 14));
        pos += 14;
    }
    let intervals_str = intervals
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let transmit_time_offset = (u16::from(b[84]) << 8) | u16::from(b[85]);
    let meter_id_crc = (u16::from(b[86]) << 8) | u16::from(b[87]);
    let packet_crc = (u16::from(b[88]) << 8) | u16::from(b[89]);

    vec![make("NETIDM")
        .device(ert_serial.to_string())
        .extra("PacketTypeID", format!("0x{packet_type_id:02X}"))
        .extra("PacketLength", packet_length.to_string())
        .extra("ApplicationVersion", application_version.to_string())
        .extra("ERTType", format!("0x{ert_type:02X}"))
        .extra("ERTSerialNumber", ert_serial.to_string())
        .extra("ConsumptionIntervalCount", consumption_interval.to_string())
        .extra("ModuleProgrammingState", format!("0x{module_state:02X}"))
        .extra("TamperCounters", tamper)
        .extra("Unknown_field_1", unknown_1)
        .extra("LastGenerationCount", last_generation.to_string())
        .extra("Unknown_field_2", unknown_2)
        .extra("LastConsumptionCount", last_consumption.to_string())
        .extra("DifferentialConsumptionIntervals", intervals_str)
        .extra("TransmitTimeOffset", transmit_time_offset.to_string())
        .extra("MeterIdCRC", format!("0x{meter_id_crc:04X}"))
        .extra("PacketCRC", format!("0x{packet_crc:04X}"))
        .extra("MeterType", ert_meter_type_name(ert_type))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// ert_scm.c — ERT Standard Consumption Message (SCM)
// ---------------------------------------------------------------------------

/// ERT Standard Consumption Message (SCM).
pub fn ert_scm(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 96 {
        return Vec::new();
    }
    let b = row_bytes(row, 12);

    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }
    if crc16(0x6f63, 0x0000, &b[2..12]) != 0 {
        return Vec::new();
    }

    let physical_tamper = (b[3] & 0xc0) >> 6;
    let ert_type = (b[3] >> 2) & 0x0f;
    let encoder_tamper = b[3] & 0x03;
    let consumption_data =
        (u32::from(b[4]) << 16) | (u32::from(b[5]) << 8) | u32::from(b[6]);
    let ert_id = (u32::from(b[2] & 0x06) << 23)
        | (u32::from(b[7]) << 16)
        | (u32::from(b[8]) << 8)
        | u32::from(b[9]);

    vec![make("ERT-SCM")
        .device(ert_id.to_string())
        .extra("physical_tamper", physical_tamper.to_string())
        .extra("ert_type", ert_type.to_string())
        .extra("encoder_tamper", encoder_tamper.to_string())
        .extra("consumption_data", consumption_data.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// esa.c — ELV Energy Counter ESA 1000/2000 and GIRA EHZ
// ---------------------------------------------------------------------------

/// In-place decryption plus checksum, as upstream `decrypt_esa()`.
fn decrypt_esa(b: &mut [u8], blen: usize) -> u16 {
    let mut pos = 0usize;
    let mut salt = 0x89u8;
    let mut crc = 0u16;

    for _ in 0..blen.saturating_sub(3) {
        let byte = b[pos];
        crc = crc.wrapping_add(u16::from(byte));
        b[pos] ^= salt;
        salt = byte.wrapping_add(0x24);
        pos += 1;
    }
    crc = crc.wrapping_add(u16::from(b[pos]));
    b[pos] ^= 0xff;

    ((u16::from(b[blen - 2]) << 8) | u16::from(b[blen - 1])).wrapping_sub(crc)
}

/// ELV Energy Counter ESA 1000/2000, GIRA EHZ (OOK_PULSE_MANCHESTER_ZEROBIT).
pub fn esa_energy(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let len = row.bits;
    if len != 176 && len != 160 {
        return Vec::new();
    }

    // The first two bytes are removed before decryption.
    let blen = len / 8 - 2;
    let mut b = get_bytes(row, 16, blen);
    let crc = decrypt_esa(&mut b, blen);

    let (model, is_gira) = if crc == 0xf00f {
        let model = match b[3] {
            0x01 => "ESAx000WZ",
            0x03 => "ESA1000Z",
            _ => "ESA-unknown",
        };
        (model, false)
    } else if crc == 0xee11 {
        ("Gira-EHZ", true)
    } else {
        return Vec::new();
    };

    let is_retry;
    let sequence_id;
    let deviceid;
    let impulses_val: u32;
    let impulses_total: u32;
    let impulse_constant: u32;
    let energy_total_val: f64;
    let energy_impulse_val: f64;
    let mut status = 0u32;
    let mut power = 0u32;

    if is_gira {
        is_retry = (b[0] >> 6) & 0x01;
        sequence_id = b[0] & 0x3f;
        deviceid = (u32::from(b[1]) << 8) | u32::from(b[2]);
        status = (u32::from(b[3]) << 8) | u32::from(b[4]);
        impulses_val = (u32::from(b[11]) << 8) | u32::from(b[12]);
        impulses_total =
            (u32::from(b[8]) << 16) | (u32::from(b[9]) << 8) | u32::from(b[10]);
        impulse_constant = (u32::from(b[16]) << 8) | u32::from(b[17] ^ b[1]);
        power = (u32::from(b[6]) << 8) | u32::from(b[7]);
    } else {
        is_retry = b[0] >> 7;
        sequence_id = b[0] & 0x7f;
        deviceid = (u32::from(b[1]) << 8) | u32::from(b[2]);
        impulses_val = (u32::from(b[9]) << 8) | u32::from(b[10]);
        impulses_total = (u32::from(b[5]) << 24)
            | (u32::from(b[6]) << 16)
            | (u32::from(b[7]) << 8)
            | u32::from(b[8]);
        impulse_constant = ((u32::from(b[14]) << 8) | u32::from(b[15])) ^ u32::from(b[1]);
    }

    energy_total_val = f64::from(impulses_total) / f64::from(impulse_constant);
    energy_impulse_val = f64::from(impulses_val) / f64::from(impulse_constant);

    let mut d = make(model)
        .device(deviceid.to_string())
        .extra("impulses", impulses_val.to_string())
        .extra("impulses_total", impulses_total.to_string())
        .extra("impulse_constant", impulse_constant.to_string())
        .reading(IsmQuantity::EnergyKwh, energy_total_val)
        .extra("impulse_kWh", energy_impulse_val.to_string())
        .extra("sequence_id", sequence_id.to_string())
        .extra("is_retry", is_retry.to_string());
    if is_gira {
        d = d
            .extra("status", status.to_string())
            .reading(IsmQuantity::PowerW, f64::from(power));
    }
    vec![d.extra("mic", "CRC").raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // apator_metra_eitn30.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(25.0, 0.0, 5000.0)
            },
            apator_metra_eitn30,
        ),
        // apator_metra_erm30.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(25.0, 0.0, 5000.0)
            },
            apator_metra_erm30,
        ),
        // arad_ms_meter.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::manchester(8.4, 100.0)
            },
            arad_ms_meter,
        ),
        // badger_orion_endpoint.c (GIF2014W-OSE)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(10.0, 0.0, 1000.0)
            },
            orion_endpoint,
        ),
        // badger_orion_endpoint.c (GIF2020OCECNA)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(5.0, 0.0, 1000.0)
            },
            orion_endpoint_2020,
        ),
        // badger_water.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(10.0, 0.0, 1000.0)
            },
            badger_orion,
        ),
        // ec3k.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 5.0,
                ..OokSpec::pcm(50.0, 3000.0, 5000.0)
            },
            ec3k,
        ),
        // efergy_e2_classic.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                sync_us: 500.0,
                ..OokSpec::pwm(64.0, 136.0, 200.0, 400.0)
            },
            efergy_e2_classic,
        ),
        // efergy_optical.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                sync_us: 500.0,
                ..OokSpec::pwm(64.0, 136.0, 0.0, 400.0)
            },
            efergy_optical,
        ),
        // elster_power_meter.c (type-1)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::manchester(28.0, 3000.0)
            },
            elster_power_meter,
        ),
        // elster_power_meter.c (type-2)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(7.0, 0.0, 4000.0)
            },
            elster_power_meter2,
        ),
        // emontx.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(2_000_000.0 / (49230.0 + 49261.0), 0.0, 1200.0)
            },
            emontx,
        ),
    ]
}
