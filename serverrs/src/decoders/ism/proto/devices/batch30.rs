//! Batch 30 of the native rtl_433 device port: car remotes, weather probes and
//! home-automation switches.
//!
//! The car remotes (Code Alarm, Continental/Honda, MIC 6SC2, Siemens 5WY72XX,
//! Nidec) are the Manchester and PWM/MC keyfobs; then the TFA pool probe, the
//! Watchman Plus oil-tank sensor, the WG-PB12V1 probe, Proove/Nexa switches, the
//! Atech-WS308, the Watts WFHT underfloor thermostat, the 2GIG KEY2E fob, the
//! Sharp SPC775 station, FS20/FHT and the Nice Flor-s gate remote.
//!
//! `SKIPPED: none` — every requested symbol is ported. Four upstream devices
//! are `.disabled = 1` (Nidec, 2GIG, FS20, Nice); the registry has no disabled
//! flag, so they are registered like any other entry.
//!
//! Where upstream leaves `tolerance` unset the slicers fall back to a computed
//! split. [`crate::decoders::ism::bitbuffer`] uses a different fallback, so the
//! entries below make the boundary explicit: PWM/PPM entries get
//! `(long - short) / 2`, which is exactly upstream's midpoint for a protocol
//! with no tolerance and no sync word.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokCoding, OokSpec};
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

/// `bitbuffer_search` with a start offset.
fn find_pattern_from(row: &BitRow, pattern: &[u8], bits: usize, from: usize) -> Option<usize> {
    if bits == 0 || row.bits < bits || from > row.bits - bits {
        return None;
    }
    (from..=row.bits - bits).find(|&at| row.pattern_at(pattern, bits, at))
}

/// rtl_433's `bitbuffer_manchester_decode`: the second chip of a pair is the
/// data bit and the first pair of equal chips ends the frame.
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

// ---------------------------------------------------------------------------
// code_alarm_car_remote.c — Code Alarm FRDPC2002 car remote
// ---------------------------------------------------------------------------
const CODE_ALARM_BUTTONS: [(&str, &[u8]); 5] = [
    ("Multiple", &[0x7]),
    ("Lock", &[0x6, 0x4]),
    ("Panic", &[0x1, 0x3]),
    ("Start", &[0x0, 0x3]),
    ("Unlock", &[0x5, 0x4]),
];

pub fn code_alarm_frdpc2000_car_remote(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 60 {
        return Vec::new();
    }
    if get_byte(row, 0) != 0x00 || get_byte(row, 1) != 0x00 {
        return Vec::new();
    }

    let bytes = get_bytes(row, 19, 5);
    let bytes_sum = add_bytes(&bytes);
    if bytes_sum == 0 || bytes_sum >= 0xff * 5 {
        return Vec::new();
    }

    let code = get_bytes(row, 23, 5);
    let id = (u32::from(code[0] ^ code[1]) << 16)
        | (u32::from(code[1] ^ code[2]) << 8)
        | u32::from(code[2] ^ code[3]);

    let button = bytes[0] >> 4;
    let mut names: Vec<&str> = Vec::new();
    for (name, vals) in CODE_ALARM_BUTTONS {
        if vals.contains(&button) {
            names.push(name);
        }
    }
    let button_str = if names.is_empty() {
        "?".to_string()
    } else {
        names.join("; ")
    };

    vec![make("CodeAlarm-FRDPC2002")
        .device(format!("{id:06X}"))
        .extra("button_code", button.to_string())
        .extra("button_str", button_str)
        .extra("data", hex_compact(&bytes).to_uppercase())
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// continental_car_remote.c — Continental KR5V2X car remote
// ---------------------------------------------------------------------------
pub fn continental_car_remote(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 132 {
        return Vec::new();
    }

    let Some(offset) = row.find_pattern(&[0xf0, 0xf0, 0x60], 20) else {
        return Vec::new();
    };
    let offset = offset + 20;
    if row.bits - offset < 112 {
        return Vec::new();
    }

    let bytes = get_bytes(row, offset, 14);

    let id = (u32::from(bytes[0]) << 24)
        | (u32::from(bytes[1]) << 16)
        | (u32::from(bytes[2]) << 8)
        | u32::from(bytes[3]);
    let button = bytes[5] >> 4;
    let sequence = (u32::from(bytes[6]) << 16) | (u32::from(bytes[7]) << 8) | u32::from(bytes[8]);
    let encrypted = (u32::from(bytes[9]) << 24)
        | (u32::from(bytes[10]) << 16)
        | (u32::from(bytes[11]) << 8)
        | u32::from(bytes[12]);

    // Upstream tests the 28-bit pattern (seven f's) for id/encrypted.
    if id == 0
        || button == 0
        || sequence == 0
        || id == 0x0fff_ffff
        || encrypted == 0x0fff_ffff
        || sequence == 0x00ff_ffff
    {
        return Vec::new();
    }

    if xor_bytes(&bytes) != 0 {
        return Vec::new();
    }

    let button_str = match button {
        0x1 => "Lock",
        0x3 => "Unlock",
        0x9 => "Trunk Long Press",
        0xa => "Trunk/Panic Short Press",
        0xb => "Panic Long Press",
        _ => "?",
    };

    vec![make("Continental-KR5V2X")
        .device(format!("{id:08X}"))
        .extra("encrypted", format!("{encrypted:08X}"))
        .extra("sequence", sequence.to_string())
        .extra("button_code", button.to_string())
        .extra("button_str", button_str)
        .extra("mic", "CHECKSUM")
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// continental_car_remote.c — Honda KR5V2X/1X keyfob (alternate decode)
// ---------------------------------------------------------------------------
pub fn honda_keyfob(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 150 || row.bits > 184 {
        return Vec::new();
    }

    let Some(bit_offset) = row.find_pattern(&[0xec, 0x0f, 0x62], 24) else {
        return Vec::new();
    };
    if bit_offset + 16 + 120 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, bit_offset + 16, 15);
    if crc8(0x2f, 0x00, &b[..14]) != b[14] {
        return Vec::new();
    }

    let device_id = (u32::from(b[2]) << 24)
        | (u32::from(b[3]) << 16)
        | (u32::from(b[4]) << 8)
        | u32::from(b[5]);
    let device_counter = (u32::from(b[7]) << 16) | (u32::from(b[8]) << 8) | u32::from(b[9]);
    let rolling_code = (u32::from(b[10]) << 24)
        | (u32::from(b[11]) << 16)
        | (u32::from(b[12]) << 8)
        | u32::from(b[13]);

    let event_str = match b[6] {
        0x21 => "Lock",
        0x22 => "Unlock",
        0x24 => "Trunk",
        0x27 => "Emergency",
        0x2d => "RemoteStart",
        _ => "?",
    };

    vec![make("Honda-KR5V2X1X")
        .device(format!("{device_id:08x}"))
        .extra("event", event_str)
        .extra("counter", format!("{device_counter:06x}"))
        .extra("code", format!("{rolling_code:08x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// mic6sc2_car_remote.c — MIC 6SC2 car remote
// ---------------------------------------------------------------------------
pub fn six_sc_two_car_remote(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 1, 48) else {
        return Vec::new();
    };
    if row.bits > 88 {
        return Vec::new();
    }

    // The XOR spans nine bytes; bytes past the row are zero in the C buffer.
    let b = get_bytes(row, 0, 11);

    if b[0] != 0x55 || b[1] != 0x54 {
        return Vec::new();
    }
    if xor_bytes(&b[2..11]) != 0 {
        return Vec::new();
    }

    // The transmission is LSB first, big endian.
    let encrypted = (u32::from(reverse8(b[5])) << 24)
        | (u32::from(reverse8(b[4])) << 16)
        | (u32::from(reverse8(b[3])) << 8)
        | u32::from(reverse8(b[2]));
    let button = reverse8(b[6]) & 0x0f;
    let sequence = (u32::from(reverse8(b[8])) << 8) | u32::from(reverse8(b[7]));

    let button_str = match button {
        0x1 => "Unlock",
        0x2 => "Lock",
        0x3 => "Trunk",
        0x4 => "Panic",
        _ => "?",
    };

    vec![make("MIC6SC2-CarRemote")
        .extra("encrypted", format!("{encrypted:08X}"))
        .extra("button_code", button.to_string())
        .extra("button_str", button_str)
        .extra("sequence", sequence.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// siemens_5wy72xx.c — Siemens 5WY72XX car remote
// ---------------------------------------------------------------------------
const SIEMENS_BUTTONS: [&str; 6] = [
    "Lock",
    "Unlock",
    "Trunk",
    "Panic",
    "Left Door",
    "Right Door",
];

pub fn siemens_5wy72xx_car_remote(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 113 {
        return Vec::new();
    }

    let Some(offset) = row.find_pattern(&[0x60, 0x01], 16) else {
        return Vec::new();
    };
    let bytes = get_bytes(row, offset + 16, 12);

    let sum = add_bytes(&bytes);
    if sum == 0 || sum == 0xff * 12 {
        return Vec::new();
    }
    if xor_bytes(&bytes) != 0 {
        return Vec::new();
    }

    let id_str = format!(
        "{:02X}{:02X}{:02X}{:02X}",
        bytes[3], bytes[2], bytes[1], bytes[0]
    );
    let button = bytes[4];
    let sequence = (u32::from(bytes[5]) << 8) | u32::from(bytes[6]);
    let encrypted_str = format!(
        "{:02X}{:02X}{:02X}{:02X}",
        bytes[10], bytes[9], bytes[8], bytes[7]
    );

    let mut names: Vec<&str> = Vec::new();
    let mut mask = 0x01u8;
    for name in SIEMENS_BUTTONS {
        if button & mask != 0 {
            names.push(name);
        }
        mask <<= 1;
    }

    vec![make("Siemens-5WY72XX")
        .device(id_str)
        .extra("encrypted", encrypted_str)
        .extra("button_code", button.to_string())
        .extra("button_str", names.join("; "))
        .extra("sequence", sequence.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// nidec_car_remote.c — Nidec OUCG8D-344H-A car remote (upstream disabled)
// ---------------------------------------------------------------------------
pub fn nidec_car_remote(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 128 {
        return Vec::new();
    }

    let Some(offset) = row.find_pattern(&[0xff, 0xff, 0xff, 0xf0], 32) else {
        return Vec::new();
    };
    let offset = offset + 32;
    if row.bits - offset < 56 {
        return Vec::new();
    }

    // Bits actually captured for the trailing 16 bit security field; the rest
    // of the extract is zero padding, not a real observation.
    let security_bits = (row.bits - offset - 48).min(16);

    let mut inv = row.clone();
    inv.invert();
    let bytes = get_bytes(&inv, offset, 8);

    let sequence = (u32::from(bytes[0]) << 8) | u32::from(bytes[1]);
    let id = (u32::from(bytes[2]) << 16) | (u32::from(bytes[3]) << 8) | u32::from(bytes[4]);
    let button = bytes[5] & 0x0f;
    let security = (u16::from(bytes[6]) << 8) | u16::from(bytes[7]);

    if bytes[5] & 0xf0 != 0x50 {
        return Vec::new();
    }
    if id == 0
        || sequence == 0
        || id == 0x00ff_ffff
        || sequence == 0x0000_ffff
        || security == 0
        || security == 0xffff
    {
        return Vec::new();
    }
    if button != 0x3 && button != 0x4 && button != 0x5 && button != 0x6 && button != 0xf {
        return Vec::new();
    }

    let button_str = match button {
        0x3 => "Lock",
        0x4 => "Unlock",
        0x5 => "Trunk/Panic Short Press",
        0x6 => "Panic Long Press",
        0xf => "Trunk Long Press",
        _ => "?",
    };

    vec![make("Nidec-OUCG8D")
        .device(format!("{id:06X}"))
        .extra("security", format!("{security:04X}"))
        .extra("security_bits", security_bits.to_string())
        .extra("sequence", sequence.to_string())
        .extra("button_code", button.to_string())
        .extra("button_str", button_str)
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// tfa_pool_thermometer.c — TFA pool temperature sensor 30.3160
// ---------------------------------------------------------------------------
pub fn tfa_pool_thermometer(bb: &BitBuffer) -> Vec<Decoded> {
    // require 7 of 10 repeats
    let Some(row) = repeated_row(bb, 7, 28) else {
        return Vec::new();
    };
    if row.bits != 28 {
        return Vec::new();
    }

    let b = get_bytes(row, 0, 4);

    let checksum_rx = (b[0] & 0xf0) >> 4;
    let checksum = (b[0] & 0x0f)
        .wrapping_add(b[1] >> 4)
        .wrapping_add(b[1] & 0x0f)
        .wrapping_add(b[2] >> 4)
        .wrapping_add(b[2] & 0x0f)
        .wrapping_add(b[3] >> 4)
        .wrapping_sub(1);

    if checksum_rx != (checksum & 0x0f) {
        return Vec::new();
    }

    let device = ((b[0] & 0x0f) << 4) | ((b[1] & 0xf0) >> 4);
    let temp_raw = (u16::from(b[1] & 0x0f) << 8) | u16::from(b[2]);
    let temp_f = if temp_raw > 2048 {
        (i32::from(temp_raw) - 4096) as f64 * 0.1
    } else {
        f64::from(temp_raw) * 0.1
    };
    let channel = (b[3] & 0xc0) >> 6;
    let battery = (b[3] & 0x20) >> 5;

    vec![make("TFA-Pool")
        .device(device.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", battery.to_string())
        .reading(IsmQuantity::TempC, temp_f)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// watchman_plus.c — Kingspan/Watchman Plus (Niveau) oil tank monitor
// ---------------------------------------------------------------------------
pub fn watchman_plus(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 || bb.rows[0].bits < 13 + 40 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let row_len = row.bits;

    let mut found: Option<(u32, u32, u8)> = None;
    let mut search_start = 0usize;
    while search_start + 13 + 40 <= row_len {
        let Some(m) = find_pattern_from(row, &[0xff, 0xf0], 13, search_start) else {
            break;
        };
        if m + 13 + 40 > row_len {
            break;
        }
        let mut pos = m + 13;
        search_start = m + 1; // try the next (possibly overlapping) match on failure

        let mut stuff_ok = true;

        // Raw 24 bit ID, MSB first as transmitted (byte 1, byte 2, byte 3).
        let mut id_raw = 0u32;
        for i in 0..3 {
            for _ in 0..8 {
                id_raw = (id_raw << 1) | u32::from(row.get_bit(pos));
                pos += 1;
            }
            if i < 2 {
                let s0 = row.get_bit(pos);
                let s1 = row.get_bit(pos + 1);
                pos += 2;
                stuff_ok &= s0 == 1 && s1 == 0;
            }
        }

        let s0 = row.get_bit(pos);
        let s1 = row.get_bit(pos + 1);
        pos += 2;
        stuff_ok &= s0 == 1 && s1 == 0;

        let mut lvl = 0u32;
        for j in 0..4 {
            lvl |= u32::from(row.get_bit(pos)) << j;
            pos += 1;
        }

        pos += 3; // unknown bits, not decoded

        let batt_low = row.get_bit(pos);
        pos += 1;

        let s2 = row.get_bit(pos);
        let s3 = row.get_bit(pos + 1);
        stuff_ok &= s2 == 1 && s3 == 0;

        if !stuff_ok || lvl > 10 {
            continue;
        }

        // Reverse the whole 24 bit ID (not per-byte), then split into eight
        // octal digits.
        let id_rev = reverse_bits(u64::from(id_raw) << 8, 32) & 0xff_ffff;
        let mut id_val: u32 = 0;
        for n in (0..8).rev() {
            let digit = (id_rev >> (n * 3)) & 0x7;
            id_val = id_val * 10 + digit as u32;
        }

        found = Some((id_val, lvl, batt_low));
        break;
    }

    let Some((id, level, battery_low)) = found else {
        return Vec::new();
    };

    let level_str = if level <= 9 {
        (b'0' + level as u8) as char
    } else {
        'F'
    };

    vec![make("Watchman-Plus")
        .device(format!("{id:08}"))
        .extra("level", level_str.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))]
}

// ---------------------------------------------------------------------------
// wg_pb12v1.c — WG-PB12V1 temperature probe
// ---------------------------------------------------------------------------
pub fn wg_pb12v1(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 48 {
        return Vec::new();
    }
    let b = get_bytes(row, 0, 6);

    if b[0] != 0xff {
        return Vec::new();
    }
    if b[1] & 0xf0 != 0x30 {
        return Vec::new();
    }
    if b[5] != crc8(0x31, 0x00, &b[1..5]) {
        return Vec::new();
    }
    if b[4] != 0xff {
        return Vec::new();
    }

    let id = b[3] & 0x1f;
    let temp_raw = (i32::from(b[1] & 0x0f) << 8) | i32::from(b[2]);
    let temp_c = f64::from(temp_raw - 400) * 0.1;

    vec![make("WG-PB12V1")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// proove.c — Proove / Nexa / KlikAanKlikUit wireless switch
// ---------------------------------------------------------------------------
pub fn proove(bb: &BitBuffer) -> Vec<Decoded> {
    // Upstream also requires exactly one sync before the row
    // (`syncs_before_row[0] == 1`); the native slicer does not count syncs, so
    // that check has no equivalent here.
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 64 {
        return Vec::new();
    }

    // Note: not manchester encoded but actually ternary.
    let databits = manchester_decode_strict(row, 0, 80);
    if databits.bits < 32 {
        return Vec::new();
    }

    let mut d = databits;
    d.invert();
    let b = get_bytes(&d, 0, 4);

    let id = (u32::from(b[0]) << 18)
        | (u32::from(b[1]) << 10)
        | (u32::from(b[2]) << 2)
        | u32::from(b[3] >> 6);
    let group_cmd = (b[3] >> 5) & 1;
    let on_bit = (b[3] >> 4) & 1;
    let channel = ((b[3] >> 2) & 0x03) ^ 0x03;
    let unit = (b[3] & 0x03) ^ 0x03;

    vec![make("Proove-Security")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("state", if on_bit != 0 { "ON" } else { "OFF" })
        .extra("unit", unit.to_string())
        .extra("group", group_cmd.to_string())
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// atech_ws308.c — Atech WS-308 temperature sensor (OOK_PULSE_RZ)
// ---------------------------------------------------------------------------

/// `pwm_decode`: 10 -> 0, 1110 -> 1; anything else ends the frame.
///
/// `out_bits` is the decoded bit budget (upstream's `out_len`), not a byte
/// count; the returned byte vector is rounded up to cover it.
fn atech_pwm_decode(row: &BitRow, out_bits: usize) -> (Vec<u8>, usize) {
    let mut out = vec![0u8; out_bits.div_ceil(8)];
    let mut pos = 0usize;
    let mut cnt = 0usize;

    for i in 0..row.bits {
        if row.get_bit(i) != 0 {
            // count 1's
            cnt += 1;
        } else {
            // decide at 0
            if pos % 8 == 0 {
                out[pos / 8] = 0;
            }
            if cnt == 1 {
                pos += 1;
            } else if cnt == 3 {
                out[pos / 8] |= 1 << (7 - (pos % 8));
                pos += 1;
            } else {
                break;
            }
            if pos >= out_bits {
                break;
            }
            cnt = 0;
        }
    }
    (out, pos)
}

pub fn atech_ws308(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 2 {
        return Vec::new();
    }
    let row = &bb.rows[1];
    if row.bits < 58 {
        return Vec::new();
    }

    let (b, len) = atech_pwm_decode(row, 32);
    if len < 28 {
        return Vec::new();
    }

    // check even nibble parity
    let chk0 = xor_bytes(&b[..3]);
    let chk = ((chk0 ^ b[3]) >> 4) ^ (chk0 & 0x0f);
    if chk != 0 {
        return Vec::new();
    }

    let id = b[0];
    let temp_raw =
        i32::from(b[1] & 0x0f) * 100 + i32::from((b[2] >> 4) & 0x0f) * 10 + i32::from(b[2] & 0x0f);
    let sign = if b[1] & 0x20 != 0 { -1 } else { 1 };
    let temp_c = f64::from(sign * temp_raw) * 0.1;

    vec![make("Atech-WS308")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "PARITY")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// watts_wfht_rf.c — Watts WFHT-LCD-RF underfloor heating thermostat
// ---------------------------------------------------------------------------
pub fn watts_wfht_rf(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 32 + 128 {
        return Vec::new();
    }

    let Some(offset) = row.find_pattern(&[0xd3, 0x91, 0xd3, 0x91], 32) else {
        return Vec::new();
    };
    let offset = offset + 32;
    if offset + 128 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, offset, 16);

    if b[0] != 0x0d {
        return Vec::new();
    }
    if b[1] != 0xff || b[2] != 0xff || b[3] != 0xfe {
        return Vec::new();
    }
    if b[4] & 0xfc != 0 {
        return Vec::new();
    }
    if b[5] == 0 && b[6] == 0 && b[7] == 0 {
        return Vec::new();
    }

    let crc8_calc = crc8(0xe6, 0x00, &b[..12]) ^ 0xbe ^ b[12];
    if crc8_calc != b[13] {
        return Vec::new();
    }

    let crc16_calc = crc16(0x8005, 0xffff, &b[..14]);
    let crc16_recv = (u16::from(b[14]) << 8) | u16::from(b[15]);
    if crc16_calc != crc16_recv {
        return Vec::new();
    }

    let mode = if b[4] & 0x02 != 0 { "heat" } else { "cool" };
    let pairing = if b[4] & 0x01 != 0 { "true" } else { "false" };
    let call_for_heat = if b[12] == 0x64 { 100 } else { 0 };

    let temp_raw = i16::from_be_bytes([b[8], b[9]]);
    let setpoint_raw = i16::from_be_bytes([b[10], b[11]]);
    let temperature_c = f64::from(temp_raw) / 10.0;
    let setpoint_c = f64::from(setpoint_raw) / 10.0;

    vec![make("Watts-WFHTLCDRF")
        .device(format!("{:02X}:{:02X}:{:02X}", b[5], b[6], b[7]))
        .extra("mode", mode)
        .extra("pairing", pairing)
        .reading(IsmQuantity::TempC, temperature_c)
        .extra("setpoint_C", format!("{setpoint_c:.1}"))
        .extra("call_for_heat", call_for_heat.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// twogig_key2e.c — 2GIG-KEY2E-345 encrypted keyfob (upstream disabled)
// ---------------------------------------------------------------------------
pub fn twogig_key2e(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 96 {
        return Vec::new();
    }

    let raw_len = row.bits;
    let Some(raw_pos) = row.find_pattern(&[0x55, 0x55, 0x56], 24) else {
        return Vec::new();
    };
    if raw_pos + 24 >= raw_len {
        return Vec::new();
    }

    let decoded = manchester_decode_strict(row, raw_pos + 24, 72);
    if decoded.bits < 72 {
        return Vec::new();
    }
    let b = get_bytes(&decoded, 0, 9);

    if b[4] != 0x25 {
        return Vec::new();
    }

    let crc_calc = crc16(0x8005, 0x4c57, &b[..7]);
    let crc_recv = (u16::from(b[7]) << 8) | u16::from(b[8]);
    if crc_calc != crc_recv {
        return Vec::new();
    }

    vec![make("TwoGig-KEY2E345")
        .extra(
            "encrypted_id",
            format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3]),
        )
        .extra("encrypted_status", format!("{:02x}{:02x}", b[5], b[6]))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// sharp_spc775.c — Sharp SPC775 weather station
// ---------------------------------------------------------------------------
pub fn sharp_spc775(bb: &BitBuffer) -> Vec<Decoded> {
    // Invert data for processing.
    let mut inv = bb.clone();
    for row in &mut inv.rows {
        row.invert();
    }

    // transmission repeats 3x, require at least 2 identical rows
    let Some(row) = repeated_row(&inv, 2, 48) else {
        return Vec::new();
    };

    let Some(pos) = row.find_pattern(&[0xa5], 8) else {
        return Vec::new();
    };
    if pos + 6 * 8 > row.bits {
        return Vec::new();
    }
    let b = get_bytes(row, pos, 6);

    let id = b[1];
    let battery_low = b[2] & 0x80;
    let temp_raw = ((u64::from(b[2] & 0x0f)) << 8) | u64::from(b[3]);
    let temp_c = sign_extend(temp_raw, 12) as f64 * 0.1;
    let humidity = b[4];
    let chk_digest = b[5];

    let chk_calc = xor_bytes(&b[..5]);
    let chk_expected = lfsr_digest8_reflect(&[chk_calc], 0x31, 0x31);
    if chk_expected != chk_digest {
        return Vec::new();
    }
    if humidity > 100 {
        return Vec::new();
    }

    vec![make("Sharp-SPC775")
        .device(id.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// fs20.c — FS20 / FHT home automation (upstream disabled)
// ---------------------------------------------------------------------------
const FS20_PREAMBLE_BITS: usize = 12;
const FS20_PARITY_BYTE_BITS: usize = 9;
const FS20_BASE_FRAME_BITS: usize = 5 * FS20_PARITY_BYTE_BITS;
const FS20_EXT_FRAME_BITS: usize = 6 * FS20_PARITY_BYTE_BITS;
const FS20_EXT_FLAG: u8 = 0x20;
const FS20_CMD_MASK: u8 = 0x1f;
const FS20_CMD_RESERVED_MIN: u8 = 0x1c;
const FHT_CMD_MASK: u8 = 0x0f;
const FHT_CMD_END_OF_SYNC: u8 = 0x00;

const FS20_CMDS: [&str; 32] = [
    "off",
    "on, 6.25%",
    "on, 12.5%",
    "on, 18.75%",
    "on, 25%",
    "on, 31.25%",
    "on, 37.5%",
    "on, 43.75%",
    "on, 50%",
    "on, 56.25%",
    "on, 62.5%",
    "on, 68.75%",
    "on, 75%",
    "on, 81.25%",
    "on, 87.5%",
    "on, 93.75%",
    "on, 100%",
    "on, last value",
    "toggle on/off",
    "dim up",
    "dim down",
    "dim up/down",
    "set timer",
    "status request",
    "off, timer",
    "on, timer",
    "last value, timer",
    "reset to default",
    "unused",
    "unused",
    "unused",
    "unused",
];

const FS20_FLAGS: [&str; 8] = [
    "(none)",
    "Extended",
    "BiDir",
    "Extended | BiDir",
    "Response",
    "Response | Extended",
    "Response | BiDir",
    "Response | Extended | BiDir",
];

const FHT_CMDS: [&str; 16] = [
    "end-of-sync",
    "valve open",
    "valve close",
    "? (0x3)",
    "? (0x4)",
    "? (0x5)",
    "valve open <ext>%",
    "? (0x7)",
    "offset adjust",
    "? (0x9)",
    "valve de-scale",
    "? (0x11)",
    "sync countdown",
    "? (0x13)",
    "beep",
    "pairing?",
];

const FHT_FLAGS: [&str; 8] = [
    "(none)",
    "Extended",
    "BS?",
    "Extended | BS?",
    "Repeat",
    "Repeat | Extended",
    "Repeat | BS?",
    "Repeat | Extended | BS?",
];

/// One parity-protected byte: eight data bits plus a ninth odd-parity bit.
fn fs20_parity_byte(row: &BitRow, pos: usize) -> (u8, bool) {
    let data = get_bits(row, pos, 8) as u8;
    let parity_bit = row.get_bit(pos + 8);
    (data, parity8(data) != parity_bit)
}

/// Find the 12-bit preamble tail; returns the data position or a negative
/// error code, as upstream does.
fn fs20_find_preamble(row: &BitRow, mut bitpos: usize) -> i32 {
    const PATTERN: [u8; 2] = [0x00, 0x10]; // 12 bits
    let row_bits = row.bits;
    let byte = |i: usize| row.bytes.get(i).copied().unwrap_or(0);

    // fast scan for 8 consecutive '0' bits
    while bitpos + FS20_PREAMBLE_BITS + FS20_BASE_FRAME_BITS <= row_bits
        && (byte(bitpos / 8 + 1) == 0 || byte(bitpos / 8) != 0)
    {
        bitpos += 8;
    }
    if bitpos > 0 {
        bitpos -= 1;
        bitpos &= !0x3;
    }

    let Some(pos) = find_pattern_from(row, &PATTERN, FS20_PREAMBLE_BITS, bitpos) else {
        return -1; // DECODE_FAIL_SANITY
    };
    let data_pos = pos + FS20_PREAMBLE_BITS;
    if data_pos + FS20_BASE_FRAME_BITS > row_bits {
        return -2; // DECODE_ABORT_LENGTH
    }
    data_pos as i32
}

pub fn fs20(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(source) = bb.rows.first() else {
        return Vec::new();
    };
    // Upstream inverts the whole bitbuffer before scanning.
    let mut row = source.clone();
    row.invert();

    let mut hc = 0u16;
    let mut address = 0u8;
    let mut cmd = 0u8;
    let mut ext = 0u8;
    let mut sum = 0u8;
    let mut found = false;
    let mut bitpos: i32 = 0;

    loop {
        bitpos = fs20_find_preamble(&row, bitpos.max(0) as usize);
        if bitpos < 0 {
            break;
        }
        let base = bitpos as usize;
        ext = 0;

        if base + FS20_BASE_FRAME_BITS > row.bits {
            break;
        }

        let (data, err) = fs20_parity_byte(&row, base);
        if err {
            continue;
        }
        hc = u16::from(data) << 8;

        let (data, err) = fs20_parity_byte(&row, base + 9);
        if err {
            continue;
        }
        hc |= u16::from(data);

        let (data, err) = fs20_parity_byte(&row, base + 18);
        if err {
            continue;
        }
        address = data;

        let (data, err) = fs20_parity_byte(&row, base + 27);
        if err {
            continue;
        }
        cmd = data;

        let (mut data, err) = fs20_parity_byte(&row, base + 36);
        if err {
            continue;
        }

        if cmd & FS20_EXT_FLAG != 0 {
            ext = data;
            if base + FS20_EXT_FRAME_BITS > row.bits {
                break;
            }

            let (d, err) = fs20_parity_byte(&row, base + 45);
            if err {
                continue;
            }
            data = d;
        }
        sum = data;

        found = true;
        break;
    }

    if !found {
        return Vec::new();
    }

    // Sum is (HC1 + HC2 + Addr + Cmd [+ Ext] + Type + Repeater-Hopcount.
    // Type is 6 for regular FS20 devices or 0xC for FHT (radiator valves).
    sum = sum.wrapping_sub((hc >> 8) as u8);
    sum = sum.wrapping_sub((hc & 0xff) as u8);
    sum = sum.wrapping_sub(address);
    sum = sum.wrapping_sub(cmd);
    sum = sum.wrapping_sub(ext);

    let is_fs20 = (6..=6 + 2).contains(&sum);
    let is_fht = (0x0c..=0x0c + 2).contains(&sum);
    if !is_fs20 && !is_fht {
        return Vec::new();
    }

    if is_fht && (cmd & FHT_CMD_MASK) == FHT_CMD_END_OF_SYNC && cmd & FS20_EXT_FLAG == 0 {
        return Vec::new();
    }

    if is_fs20 && (cmd & FS20_CMD_MASK) >= FS20_CMD_RESERVED_MIN {
        return Vec::new();
    }

    if hc == 0 && address == 0 {
        return Vec::new();
    }

    // convert address to fs20 format (base4+1)
    let mut ad_b4: u32 = 0;
    let mut a = address;
    for i in 0..4 {
        ad_b4 += (u32::from(a % 4) + 1) << (i * 4);
        a /= 4;
    }

    // convert housecode to fs20 format (base4+1)
    let mut hc_b4: u32 = 0;
    let mut h = hc;
    for i in 0..8 {
        hc_b4 += (u32::from(h % 4) + 1) << (i * 4);
        h /= 4;
    }

    let (model, command, flags) = if is_fs20 {
        (
            "FS20",
            FS20_CMDS[(cmd & FS20_CMD_MASK) as usize],
            FS20_FLAGS[(cmd >> 5) as usize],
        )
    } else {
        (
            "FHT",
            FHT_CMDS[(cmd & FHT_CMD_MASK) as usize],
            FHT_FLAGS[(cmd >> 5) as usize],
        )
    };

    vec![make(model)
        .extra("housecode", format!("{hc_b4:x}"))
        .extra("address", format!("{ad_b4:x}"))
        .extra("command", command)
        .extra("flags", flags)
        .extra("ext", format!("{ext:x}"))
        .extra("mic", "PARITY")]
}

// ---------------------------------------------------------------------------
// nice_flor_s.c — Nice Flor-s gate remote (upstream disabled)
// ---------------------------------------------------------------------------
const NICE_LEAF_NODE: [u8; 32] = [
    25, 5, 63, 97, 203, 109, 69, 10, 3, 7, 64, 5, 71, 134, 180, 74, 41, 158, 102, 199, 93, 118,
    175, 101, 60, 77, 143, 174, 103, 148, 29, 85,
];

fn nice_xor_array(p: &mut [u8; 7], k: u8) {
    for i in 1..6 {
        p[i] ^= k;
    }
}

/// The device's proprietary obfuscation step.
fn nice_pl_reverse(p: &mut [u8; 7]) -> u16 {
    let mut k = !p[4];
    p[5] = !p[5];
    p[4] = !p[2];
    p[2] = !p[0];
    p[0] = k;
    k = !p[3];
    p[3] = !p[1];
    p[1] = k;

    for y in 0..2 {
        k = NICE_LEAF_NODE[(p[0] >> 3) as usize].wrapping_add(0x25);
        nice_xor_array(p, k);
        p[5] &= 0x0f;
        p[0] ^= k & 0x7;
        k = NICE_LEAF_NODE[(p[0] & 0x1f) as usize];
        nice_xor_array(p, k);
        p[5] &= 0x0f;
        p[0] ^= k & 0xe0;
        if y == 0 {
            k = p[0];
            p[0] = p[1];
            p[1] = k;
        }
    }
    (u16::from(p[1]) << 8) | u16::from(p[0])
}

pub fn nice_flor_s(bb: &BitBuffer) -> Vec<Decoded> {
    // Upstream wants two rows with an empty second one, the state the PWM
    // slicer leaves behind before the reset gap is closed. The native slicer
    // drops that trailing empty row, so a single row is the equivalent.
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits != 52 && row.bits != 72 {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();

    let mut t_buf = [0u8; 7];
    t_buf[0] = (get_byte(&inv, 0) >> 4) & 0x0f;
    for i in 0..6 {
        t_buf[i + 1] =
            ((get_byte(&inv, i * 8) << 4) & 0xf0) | ((get_byte(&inv, (i + 1) * 8) >> 4) & 0x0f);
    }

    let mut p = [0u8; 7];
    p[5] = t_buf[1] & 0x0f;
    p[4] = t_buf[2];
    p[3] = t_buf[3];
    p[2] = t_buf[4];
    p[1] = t_buf[5];
    p[0] = t_buf[6];

    let code = nice_pl_reverse(&mut p);

    let serial = (u32::from(p[5]) << 24)
        | (u32::from(p[4]) << 16)
        | (u32::from(p[3]) << 8)
        | u32::from(p[2]);
    let button_id = t_buf[0] & 0x0f;
    let count = ((t_buf[1] >> 4) & 0x0f) ^ (t_buf[0] & 0x0f) ^ 0x0f;

    vec![make("Nice-FlorS")
        .extra("button", button_id.to_string())
        .extra("serial", format!("{serial:07x}"))
        .extra("code", format!("{code:04x}"))
        .extra("count", count.to_string())]
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------
pub fn entries() -> Vec<Protocol> {
    vec![
        // OOK_PULSE_MANCHESTER_ZEROBIT, 550/1100, reset 1600, tol 100
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                ..OokSpec::manchester(550.0, 1600.0)
            },
            code_alarm_frdpc2000_car_remote,
        ),
        // FSK_PULSE_MANCHESTER_ZEROBIT, 100/200, reset 1500
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::manchester(100.0, 1500.0),
            continental_car_remote,
        ),
        // FSK_PULSE_MANCHESTER_ZEROBIT, 60/120, reset 1500
        Protocol::fsk_pulse(RTL433, OokSpec::manchester(60.0, 1500.0), honda_keyfob),
        // OOK_PULSE_MANCHESTER_ZEROBIT, 250, reset 10000
        Protocol::ook(
            RTL433,
            OokSpec::manchester(250.0, 10000.0),
            six_sc_two_car_remote,
        ),
        // OOK_PULSE_MANCHESTER_ZEROBIT, 220, reset 10000
        Protocol::ook(
            RTL433,
            OokSpec::manchester(220.0, 10000.0),
            siemens_5wy72xx_car_remote,
        ),
        // FSK_PULSE_PWM, 250/500, reset 1000
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pwm(250.0, 500.0, 0.0, 1000.0)
            },
            nidec_car_remote,
        ),
        // OOK_PULSE_PPM, 2000/4600, gap 7800, reset 10000
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1300.0,
                ..OokSpec::ppm(2000.0, 4600.0, 7800.0, 10000.0)
            },
            tfa_pool_thermometer,
        ),
        // OOK_PULSE_PWM, 3299/4107, reset 5000
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 404.0,
                ..OokSpec::pwm(3299.0, 4107.0, 0.0, 5000.0)
            },
            watchman_plus,
        ),
        // OOK_PULSE_PWM, 564/1476, reset 2500
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 456.0,
                ..OokSpec::pwm(564.0, 1476.0, 0.0, 2500.0)
            },
            wg_pb12v1,
        ),
        // OOK_PULSE_PPM, 270/1300, sync 2650, gap 1500, reset 2800, tol 200
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 2650.0,
                tolerance_us: 200.0,
                ..OokSpec::ppm(270.0, 1300.0, 1500.0, 2800.0)
            },
            proove,
        ),
        // OOK_PULSE_RZ (PCM slicer), 1600/1832, gap 2500, reset 9000
        Protocol::ook(
            RTL433,
            OokSpec {
                short_us: 1600.0,
                long_us: 1832.0,
                sync_us: 0.0,
                gap_limit_us: 2500.0,
                reset_limit_us: 9000.0,
                tolerance_us: 0.0,
                coding: OokCoding::Pcm,
            },
            atech_ws308,
        ),
        // OOK_PULSE_MANCHESTER_ZEROBIT, 460, reset 900
        Protocol::ook(RTL433, OokSpec::manchester(460.0, 900.0), watts_wfht_rf),
        // OOK_PULSE_PCM, 136/136, reset 408
        Protocol::ook(RTL433, OokSpec::pcm(136.0, 0.0, 408.0), twogig_key2e),
        // FSK_PULSE_PWM, 225/425, gap 2900, reset 10000
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                ..OokSpec::pwm(225.0, 425.0, 2900.0, 10000.0)
            },
            sharp_spc775,
        ),
        // OOK_PULSE_PWM, 400/600, reset 9000
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                ..OokSpec::pwm(400.0, 600.0, 0.0, 9000.0)
            },
            fs20,
        ),
        // OOK_PULSE_PWM, 500/1000, sync 1500, gap 2000, reset 5000, tol 100
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 1500.0,
                tolerance_us: 100.0,
                ..OokSpec::pwm(500.0, 1000.0, 2000.0, 5000.0)
            },
            nice_flor_s,
        ),
    ]
}

// No tests live here: the batch is checked by the registry-wide parser
// robustness tests once it is wired into [`super::entries`].
