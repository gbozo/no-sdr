//! Batch 33 of the native rtl_433 device port.
//!
//! The GE Color Effects remote, the two Govee FSK thermometers, the Hanwell
//! ML/RL4000 logger, the three Holman/AOK WS5029 variants, the Honeywell CM921
//! thermostat, the Insteon home-automation protocol and the ELV WS 2000
//! weather station. Each function follows the corresponding
//! `src/devices/*.c` callback; the section comments name the upstream file.
//!
//! The Govee family shares one envelope (sync word, 128-byte XOR key,
//! CRC-16/AUG-CCITT), so the unwrap is factored into `govee_unwrap`. The two
//! Holman PWM devices share the upstream `holman_ws5029pwm_decode` callback.
//!
//! `hanwell_ml4000` and `elv_ws2000` are `disabled` upstream; the registry does
//! not model that flag, so they are ported anyway.
//!
//! `SKIPPED: none`.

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

/// `bitbuffer_search` starting at an arbitrary bit offset. Upstream returns
/// `bits_per_row` when the pattern is absent; `None` is the same thing here.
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

/// `bitbuffer_manchester_decode`: decode `max_out` output bits starting at
/// `start`, stopping on the first equal-chip pair, and return the consumed
/// input position along with the decoded row. The position is what the CM921
/// and Insteon decoders use to check how much of the row was consumed.
fn manchester_decode_at(row: &BitRow, start: usize, max_out: usize) -> (BitRow, usize) {
    let mut len = row.bits;
    if max_out != 0 && len > start + max_out * 2 {
        len = start + max_out * 2;
    }
    let mut ipos = start;
    let mut out = BitRow::new();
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

/// A fixed-point list, for the upstream `DATA_ARRAY` fields.
fn fmt_list(values: &[f64], decimals: usize) -> String {
    let parts: Vec<String> = values
        .iter()
        .map(|v| format!("{:.*}", decimals, v))
        .collect();
    format!("[{}]", parts.join(", "))
}

// ---------------------------------------------------------------------------
// ge_coloreffects.c — GE Color Effects remote
// ---------------------------------------------------------------------------
/// Decode the `10 = 0`, `1100 = 1` line code.
fn ge_coloreffects_packet(row: &BitRow, start: usize) -> BitRow {
    let mut decoded = BitRow::new();
    let mut ipos = start;

    while ipos < row.bits {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        let bit2 = row.get_bit(ipos);
        ipos += 1;

        if bit1 == 1 && bit2 == 0 {
            decoded.push_bit(0);
        } else if bit1 == 1 && bit2 == 1 {
            let bit3 = row.get_bit(ipos);
            ipos += 1;
            let bit4 = row.get_bit(ipos);
            ipos += 1;
            if bit3 == 0 && bit4 == 0 {
                decoded.push_bit(1);
            } else {
                break;
            }
        } else {
            break;
        }
    }

    decoded
}

pub fn ge_coloreffects(bb: &BitBuffer) -> Vec<Decoded> {
    // Frame preamble: 11001100 11001100 11001100 11001100 11001100 11111111 00000000
    const PREAMBLE: [u8; 3] = [0xcc, 0xff, 0x00];
    // Sync pulse/gap might be sliced short.
    const PREAMBLE_ALT: [u8; 3] = [0xcc, 0xfe, 0x00];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut bitpos = 0usize;

    // Find a preamble with enough bits after it that it could be a complete
    // packet (if the device id and command were all zeros).
    loop {
        let mut next = None;
        for (pattern, bits) in [
            (&PREAMBLE[..], 24usize),
            (&PREAMBLE[..], 23),
            (&PREAMBLE_ALT[..], 23),
            (&PREAMBLE_ALT[..], 22),
        ] {
            if let Some(pos) = find_pattern_from(row, pattern, bits, bitpos) {
                let after = pos + bits;
                if after + 33 <= row.bits {
                    next = Some(after);
                    break;
                }
            }
        }
        let Some(after) = next else { break };

        bitpos = after;
        let decoded = ge_coloreffects_packet(row, bitpos);
        // Frame should be 17 decoded bits (not including preamble).
        if decoded.bits == 17 {
            let b0 = get_byte(&decoded, 0);
            let b1 = get_byte(&decoded, 8);
            // First two bits and the last bit must be zero.
            if b0 & 0xc0 == 0 && get_byte(&decoded, 16) & 0x80 == 0 {
                let command = match b1 {
                    0x5a => "change".to_string(),
                    0xaa => "on".to_string(),
                    0x55 => "off".to_string(),
                    _ => format!("0x{b1:x}"),
                };
                out.push(
                    make("GE-ColorEffects")
                        .device(format!("0x{b0:x}"))
                        .extra("command", command)
                        .raw(&decoded.extract(0, 17)),
                );
            }
        }
        bitpos += 1;
    }

    out
}

// ---------------------------------------------------------------------------
// govee_h5112.c / govee_h5310.c — shared Govee FSK envelope
// ---------------------------------------------------------------------------
const GOVEE_SYNC: [u8; 3] = [0x2c, 0x4c, 0x4a];
const GOVEE_SYNC_SKEW: [u8; 3] = [0x16, 0x26, 0x25];
const GOVEE_KEY: &[u8] =
    b"s6amyEvO8UslCY0eZjgc2S6APCVLgLxzFvL2Z5GWPW7fKVjy2oAU6uiKU3lZCHm62VYQQuCtgxzPgGd8UDRPVZpDRAsh5EdYq1E4j4morJ3vd6tWx8BiWOLDc2I8wKUK";
const GOVEE_CRC_POLY: u16 = 0x1021;
const GOVEE_CRC_INIT: u16 = 0x1d0f;
const GOVEE_MIN_FRAME: usize = 7;
const GOVEE_MAX_FRAME: usize = 128;

/// Locate the sync word in any row, validate the outer envelope and the
/// CRC-16/AUG-CCITT, then XOR-decrypt the payload. Returns the outer length
/// and the decrypted bytes.
fn govee_unwrap(bb: &BitBuffer) -> Option<(usize, Vec<u8>)> {
    let mut found = None;
    for row in &bb.rows {
        if row.bits < 8 * GOVEE_MIN_FRAME {
            continue;
        }
        if let Some(pos) = row.find_pattern(&GOVEE_SYNC, 24) {
            found = Some((row, pos));
            break;
        }
        // The device preamble is MSB-first; depending on demod lock, bytes can
        // arrive shifted by one bit, turning 2c 4c 4a into 16 26 25.
        if let Some(pos) = row.find_pattern(&GOVEE_SYNC_SKEW, 24) {
            found = Some((row, pos + 1));
            break;
        }
    }
    let (row, sync_pos) = found?;
    let sync_pos = sync_pos + 24;

    let bits_after_sync = row.bits.saturating_sub(sync_pos);
    if bits_after_sync < 8 * 4 {
        return None;
    }
    let bytes_after_sync = (bits_after_sync / 8).min(GOVEE_MAX_FRAME);
    let frame = get_bytes(row, sync_pos, bytes_after_sync);

    let outer_len = usize::from(frame[0]);
    if !(4..=GOVEE_MAX_FRAME - 1).contains(&outer_len) {
        return None;
    }
    if bytes_after_sync < 1 + outer_len {
        return None;
    }

    let enc_len = outer_len - 3;
    let crc_calc = crc16(GOVEE_CRC_POLY, GOVEE_CRC_INIT, &frame[2..2 + enc_len]);
    let crc_offs = 2 + enc_len;
    let crc_recv = (u16::from(frame[crc_offs]) << 8) | u16::from(frame[crc_offs + 1]);
    if crc_calc != crc_recv {
        return None;
    }

    let seed = usize::from(frame[1]);
    let dec = (0..enc_len)
        .map(|i| frame[2 + i] ^ GOVEE_KEY[(i + seed) % GOVEE_KEY.len()])
        .collect();

    Some((outer_len, dec))
}

/// Canonical Govee ID: the on-wire 32-bit ID with its two 16-bit half-words
/// swapped, matching `govee_h5059`.
fn govee_ids(dec: &[u8]) -> (u32, u32) {
    let id_wire = (u32::from(dec[1]) << 24)
        | (u32::from(dec[2]) << 16)
        | (u32::from(dec[3]) << 8)
        | u32::from(dec[4]);
    let id = ((id_wire & 0xffff) << 16) | ((id_wire >> 16) & 0xffff);
    (id, id_wire)
}

/// Unpack one 11/11/10-bit packed sensor word: probe 2 temperature, probe 1
/// temperature and humidity, in 0.1 counts zero-anchored at -40 C.
fn govee_sensor_word(dec: &[u8], base: usize) -> (f64, f64, f64) {
    let packed = u32::from_le_bytes([dec[base], dec[base + 1], dec[base + 2], dec[base + 3]]);
    let probe2 = f64::from(packed & 0x7ff) / 10.0 - 40.0;
    let probe1 = f64::from((packed >> 11) & 0x7ff) / 10.0 - 40.0;
    let humidity = f64::from((packed >> 22) & 0x3ff) / 10.0;
    (probe1, probe2, humidity)
}

// ---------------------------------------------------------------------------
// govee_h5112.c — Govee Dual-Probe Thermometer H5112
// ---------------------------------------------------------------------------
pub fn govee_h5112(bb: &BitBuffer) -> Vec<Decoded> {
    const MSG_PERIODIC: u8 = 0x13;
    const PERIODIC_DEC_LEN: usize = 57;
    const MSG_TRIGGERED: u8 = 0x71;
    const TRIGGERED_DEC_LEN: usize = 28;
    const MIN_DEC: usize = 10;
    const HISTORY_OFFSET: usize = 17;
    const HISTORY_COUNT: usize = 10;

    let Some((_, dec)) = govee_unwrap(bb) else {
        return Vec::new();
    };
    let enc_len = dec.len();
    if enc_len < MIN_DEC {
        return Vec::new();
    }

    let msg_class = dec[0];
    let periodic = msg_class == MSG_PERIODIC && enc_len == PERIODIC_DEC_LEN;
    let triggered = msg_class == MSG_TRIGGERED && enc_len == TRIGGERED_DEC_LEN;
    if !periodic && !triggered {
        return Vec::new();
    }

    let (id, id_wire) = govee_ids(&dec);
    let battery_pct = dec[5];
    let (probe1_c, probe2_c, humidity) = govee_sensor_word(&dec, 6);

    // Humidity above 100 % is impossible; this structurally rejects a Govee
    // H5310 status reply sharing msg_class 0x71 and its payload length.
    if humidity > 100.0 {
        return Vec::new();
    }

    let has_history = periodic && enc_len >= HISTORY_OFFSET + HISTORY_COUNT * 4;
    let mut history_t1 = Vec::new();
    let mut history_t2 = Vec::new();
    let mut history_hum = Vec::new();
    if has_history {
        for i in 0..HISTORY_COUNT {
            let base = HISTORY_OFFSET + i * 4;
            let (t1, t2, hum) = govee_sensor_word(&dec, base);
            history_t1.push(t1);
            history_t2.push(t2);
            history_hum.push(hum);
        }
    }

    let mut d = make("Govee-H5112")
        .device(format!("{id:08x}"))
        .extra("id_wire", format!("{id_wire:08x}"))
        .extra("battery_ok", bool_int(battery_pct > 0))
        .extra("battery_pct", battery_pct.to_string())
        .reading(IsmQuantity::TempC, probe1_c)
        .extra("temperature_2_C", format!("{probe2_c:.1}"))
        .reading(IsmQuantity::HumidityPct, humidity);
    if has_history {
        d = d
            .extra("temperature_C_history", fmt_list(&history_t1, 1))
            .extra("temperature_2_C_history", fmt_list(&history_t2, 1))
            .extra("humidity_history", fmt_list(&history_hum, 1));
    }
    d = d.extra("mic", "CRC").raw(&dec);

    vec![d]
}

// ---------------------------------------------------------------------------
// govee_h5310.c — Govee Pool/Spa Thermometer H5310
// ---------------------------------------------------------------------------
pub fn govee_h5310(bb: &BitBuffer) -> Vec<Decoded> {
    const TEMP_OUTER_LEN: usize = 0x10;
    const TEMP_MARKER: u8 = 0x11;
    const TEMP_BATTERY_OFFSET: usize = 6;
    const TEMP_LO_OFFSET: usize = 7;
    const TEMP_HI_OFFSET: usize = 8;

    const PERIODIC_OUTER_LEN: usize = 0x3d;
    const PERIODIC_MARKER: u8 = 0x1b;
    const PERIODIC_BATTERY_OFFSET: usize = 5;
    const PERIODIC_LO_OFFSET: usize = 6;
    const PERIODIC_HI_OFFSET: usize = 7;

    const STATUS_OUTER_LEN: usize = 0x1f;
    const STATUS_MARKER: u8 = 0x71;
    const STATUS_BATTERY_OFFSET: usize = 5;
    const STATUS_LO_OFFSET: usize = 6;
    const STATUS_HI_OFFSET: usize = 7;

    const TEMP_SLOPE: f64 = 10.0;
    const TEMP_OFFSET: f64 = 33168.0;
    const TEMP_MIN_C: f64 = -20.0;
    const TEMP_MAX_C: f64 = 60.0;

    let Some((outer_len, dec)) = govee_unwrap(bb) else {
        return Vec::new();
    };

    let is_temp_frame = outer_len == TEMP_OUTER_LEN;
    let is_periodic_frame = outer_len == PERIODIC_OUTER_LEN;
    let is_status_frame = outer_len == STATUS_OUTER_LEN;
    if !is_temp_frame && !is_periodic_frame && !is_status_frame {
        return Vec::new();
    }

    // A CRC-valid frame should carry the marker matching its outer length.
    let expected_marker = if is_temp_frame {
        TEMP_MARKER
    } else if is_periodic_frame {
        PERIODIC_MARKER
    } else {
        STATUS_MARKER
    };
    if dec[0] != expected_marker {
        return Vec::new();
    }

    let (id, id_wire) = govee_ids(&dec);

    let (battery_pct, raw, event) = if is_temp_frame {
        let raw = u16::from(dec[TEMP_LO_OFFSET]) | (u16::from(dec[TEMP_HI_OFFSET]) << 8);
        (dec[TEMP_BATTERY_OFFSET], raw, "Temperature Update")
    } else if is_periodic_frame {
        let raw = u16::from(dec[PERIODIC_LO_OFFSET]) | (u16::from(dec[PERIODIC_HI_OFFSET]) << 8);
        (dec[PERIODIC_BATTERY_OFFSET], raw, "Periodic Update")
    } else {
        // A genuine H5310 status frame carries the constant pair 0xcc 0xff.
        if dec[8] != 0xcc || dec[9] != 0xff {
            return Vec::new();
        }
        let raw = u16::from(dec[STATUS_LO_OFFSET]) | (u16::from(dec[STATUS_HI_OFFSET]) << 8);
        (dec[STATUS_BATTERY_OFFSET], raw, "Status")
    };

    let temperature_c = (f64::from(raw) - TEMP_OFFSET) / TEMP_SLOPE;
    if temperature_c < TEMP_MIN_C || temperature_c > TEMP_MAX_C {
        return Vec::new();
    }

    vec![make("Govee-H5310")
        .device(format!("{id:08x}"))
        .extra("id_wire", format!("{id_wire:08x}"))
        .extra("event", event)
        .extra("battery_ok", bool_int(battery_pct > 0))
        .extra("battery_pct", battery_pct.to_string())
        .reading(IsmQuantity::TempC, temperature_c)
        .extra("mic", "CRC")
        .raw(&dec)]
}

// ---------------------------------------------------------------------------
// hanwell_ml4000.c — Hanwell ML/RL4000-series Radiologger
// ---------------------------------------------------------------------------
pub fn hanwell_ml4000(bb: &BitBuffer) -> Vec<Decoded> {
    let mut inverted = bb.clone();
    for row in &mut inverted.rows {
        row.invert();
    }

    // The real 40-bit frame is always the last row; earlier rows are leftover
    // sync/preamble noise.
    let Some(row) = inverted.rows.last() else {
        return Vec::new();
    };
    if row.bits < 40 || row.bits > 41 {
        return Vec::new();
    }

    let mut b = get_bytes(row, 0, 5);
    for v in &mut b {
        *v = reverse8(*v);
    }

    // Reject all-zero bytes, they pass the checksum.
    if b.iter().all(|v| *v == 0) {
        return Vec::new();
    }

    let checksum = b[..4].iter().fold(0u8, |a, v| a.wrapping_add(*v));
    if checksum != b[4] {
        return Vec::new();
    }

    let id = b[0];
    let humidity_raw = (u16::from(b[1]) << 4) | u16::from(b[3] >> 4);
    let temperature_raw = (u16::from(b[2]) << 4) | u16::from(b[3] & 0x0f);

    vec![make("Hanwell-ML4000")
        .device(id.to_string())
        .extra("temperature_raw", temperature_raw.to_string())
        .extra("humidity_raw", humidity_raw.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// holman_ws5029.c — AOK/Holman WS5029, Conrad AOK-5056 (PCM)
// ---------------------------------------------------------------------------
const WIND_DIR_DEGR: [i32; 16] = [
    0, 23, 45, 68, 90, 113, 135, 158, 180, 203, 225, 248, 270, 293, 315, 338,
];

pub fn holman_ws5029pcm(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xaa, 0xaa, 0x98, 0xf3, 0xa5];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let bits = row.bits;
    if bits < 192 {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&PREAMBLE, 48) else {
        return Vec::new();
    };
    if pos >= bits {
        return Vec::new();
    }

    let b = get_bytes(row, pos + 48, 18);

    let chk_digest = b[12];
    let chk_calc = xor_bytes(&b[..12]);
    // Reverse Galois algorithm (gen = 0x00, key = 0x31).
    if lfsr_digest8_reflect(&[chk_calc], 0x00, 0x31) != chk_digest {
        return Vec::new();
    }

    let device_id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let temp_word = (u16::from(b[2]) << 8) | (u16::from(b[3]) & 0xf0);
    let temp_c = f64::from(i32::from(temp_word as i16) >> 4) * 0.1;
    let humidity = ((b[3] & 0x0f) << 4) | ((b[4] & 0xf0) >> 4);
    let rain_raw = (u16::from(b[4] & 0x0f) << 8) | u16::from(b[5]);
    let speed_kmh = f64::from(b[6]);
    let direction_deg = WIND_DIR_DEGR[usize::from((b[7] & 0xf0) >> 4)];
    let light_lux =
        (i32::from(b[8] & 0x7f) << 10) | (i32::from(b[9]) << 2) | i32::from((b[10] & 0xc0) >> 6);

    if bits < 200 && light_lux == 0 {
        // Model without UV/LUX sensor.
        let rain_mm = f64::from(rain_raw) * 0.79;
        return vec![make("Holman-WS5029")
            .device(format!("{device_id:04X}"))
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .reading(IsmQuantity::RainMm, rain_mm)
            .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
            .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
            .reading(IsmQuantity::WindDirDeg, f64::from(direction_deg))
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    } else if bits < 221 {
        // Model with UV/LUX sensor.
        let rain_mm = f64::from(rain_raw);
        let uv_index = ((b[7] & 0x07) << 1) | ((b[8] & 0x80) >> 7);
        let battery_low = (b[10] & 0x30) >> 4;
        let counter = (u16::from(b[10] & 0x0f) << 8) | u16::from(b[11]);
        return vec![make("AOK-5056")
            .device(format!("{device_id:04X}"))
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .reading(IsmQuantity::RainMm, rain_mm)
            .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
            .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
            .reading(IsmQuantity::WindDirDeg, f64::from(direction_deg))
            .reading(IsmQuantity::UvIndex, f64::from(uv_index))
            .reading(IsmQuantity::LuxLx, f64::from(light_lux))
            .extra("counter", counter.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// holman_ws5029.c — WS5029 PWM (FSK and OOK share the callback)
// ---------------------------------------------------------------------------
/// `xor_shift_bytes` from PR #2419.
fn xor_shift_bytes(message: &[u8], shift_up: u8) -> u8 {
    let mut result0 = 0u8;
    for i in (0..message.len()).step_by(2) {
        result0 ^= message[i];
    }
    let mut result1 = 0u8;
    for i in (1..message.len()).step_by(2) {
        result1 ^= message[i];
    }
    let mut resultx = 0u8;
    for j in 0..7 {
        if shift_up & (1 << j) != 0 {
            resultx ^= result0.wrapping_shl(j + 1);
        }
    }
    result0 ^ result1 ^ resultx
}

fn holman_ws5029pwm_decode(bb: &BitBuffer) -> Vec<Decoded> {
    // Preamble/device, inverted.
    const PREAMBLE: [u8; 3] = [0x55, 0x5a, 0x67];

    let Some(target) = repeated_row(bb, 3, 96) else {
        return Vec::new();
    };
    if target.bits != 96 {
        return Vec::new();
    }

    let Some(index) = bb.rows.iter().position(|r| r == target) else {
        return Vec::new();
    };
    let original = &bb.rows[index];

    // Test for preamble / device code before inverting.
    if !original.pattern_at(&PREAMBLE, 24, 0) {
        return Vec::new();
    }

    // Invert the row for processing.
    let mut inverted = original.clone();
    inverted.invert();
    let b = get_bytes(&inverted, 0, 11);

    let chk_digest = b[10];
    if xor_shift_bytes(&b[..10], 0x18) != chk_digest {
        return Vec::new();
    }

    let id = b[3];
    let battery_low = b[4] & 0x80;
    let temp_word = (u16::from(b[4] & 0x0f) << 12) | (u16::from(b[5]) << 4);
    let temp_c = f64::from(i32::from(temp_word as i16) >> 4) * 0.1;
    let humidity = b[6];
    let rain_mm = f64::from((u16::from(b[7]) << 4) + u16::from(b[8] >> 4)) * 0.79;
    let speed_kmh = f64::from((u16::from(b[8] & 0x0f) << 4) + u16::from(b[9] >> 4));
    let wind_dir = b[9] & 0x0f;
    let wind_dir_deg = (f64::from(wind_dir) * 22.5) as i32;

    vec![make("Holman-WS5029")
        .device(id.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .reading(IsmQuantity::RainMm, rain_mm)
        .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
        .extra("wind_avg_km_h", format!("{speed_kmh:.1}"))
        .reading(IsmQuantity::WindDirDeg, f64::from(wind_dir_deg))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

pub fn holman_ws5029pwm(bb: &BitBuffer) -> Vec<Decoded> {
    holman_ws5029pwm_decode(bb)
}

pub fn holman_ws5029pwm_ook(bb: &BitBuffer) -> Vec<Decoded> {
    holman_ws5029pwm_decode(bb)
}

// ---------------------------------------------------------------------------
// honeywell_cm921.c — Honeywell CM921 thermostat (Evohome subset)
// ---------------------------------------------------------------------------
/// `decode_10to8`: one start bit (0), eight data bits, one stop bit (1).
fn cm921_decode_10to8(row: &BitRow, pos: usize, end: usize) -> Option<u8> {
    if pos + 10 > end {
        return None;
    }
    if row.get_bit(pos) != 0 {
        return None;
    }
    if row.get_bit(pos + 9) != 1 {
        return None;
    }
    Some(get_byte(row, pos + 1))
}

struct Cm921Message {
    #[allow(dead_code)]
    header: u8,
    num_device_ids: u8,
    device_ids: [[u8; 3]; 4],
    command: u16,
    payload: Vec<u8>,
}

fn cm921_parse_msg(packet: &BitRow) -> Option<Cm921Message> {
    if packet.bits < 8 {
        return None;
    }
    let num_bytes = packet.bits / 8;
    let bytes = get_bytes(packet, 0, num_bytes);

    // Checksum: all bytes add up to 0.
    if (add_bytes(&bytes) & 0xff) != 0 {
        return None;
    }

    let byte_at = |index: usize| bytes.get(index).copied().unwrap_or(0);

    let header = byte_at(0);
    let num_device_ids = match header {
        0x14 => 1,
        0x18 | 0x1c | 0x10 | 0x3c => 2,
        _ => (header >> 2) & 0x03,
    };

    let mut ipos = 1usize;
    let mut device_ids = [[0u8; 3]; 4];
    for entry in device_ids.iter_mut().take(usize::from(num_device_ids)) {
        for byte in entry.iter_mut() {
            *byte = byte_at(ipos);
            ipos += 1;
        }
    }

    let command = (u16::from(byte_at(ipos)) << 8) | u16::from(byte_at(ipos + 1));
    ipos += 2;
    let payload_length = usize::from(byte_at(ipos));
    ipos += 1;

    if ipos + payload_length + 1 > num_bytes {
        return None; // truncated message
    }

    let payload = bytes[ipos..ipos + payload_length].to_vec();

    Some(Cm921Message {
        header,
        num_device_ids,
        device_ids,
        command,
        payload,
    })
}

/// Read a payload byte the way upstream's zero-initialised `payload[256]`
/// does, for commands that do not check the payload length.
fn pay(payload: &[u8], index: usize) -> u8 {
    payload.get(index).copied().unwrap_or(0)
}

pub fn honeywell_cm921(bb: &BitBuffer) -> Vec<Decoded> {
    // Preamble with start/stop bits: 0101010101 0111111111 0000000001.
    const PREAMBLE: [u8; 4] = [0x55, 0x5f, 0xf0, 0x04];
    const PREAMBLE_BITS: usize = 30;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 60 {
        return Vec::new();
    }

    let Some(preamble_start) = row.find_pattern(&PREAMBLE, PREAMBLE_BITS) else {
        return Vec::new();
    };
    let start = preamble_start + PREAMBLE_BITS;
    let len = row.bits.saturating_sub(start);
    if len < 8 {
        return Vec::new();
    }
    let end = start + len;

    // Each byte is surrounded by start/stop bits.
    let mut bytes = BitRow::new();
    let mut pos = start;
    while pos < end {
        let Some(byte) = cm921_decode_10to8(row, pos, end) else {
            break;
        };
        for i in 0..8 {
            bytes.push_bit((byte >> i) & 1);
        }
        pos += 10;
    }

    // Skip the Manchester-breaking header.
    const HEADER: [u8; 3] = [0x33, 0x55, 0x53];
    if get_byte(&bytes, 0) != HEADER[0]
        || get_byte(&bytes, 8) != HEADER[1]
        || get_byte(&bytes, 16) != HEADER[2]
    {
        return Vec::new();
    }

    // Find the footer 0x35 (0x55*).
    let mut fi = bytes.bits as isize - 8;
    let mut seen_aa = false;
    while fi >= 0 && get_byte(&bytes, fi as usize) == 0x55 {
        seen_aa = true;
        fi -= 8;
    }
    if !seen_aa || fi < 0 || get_byte(&bytes, fi as usize) != 0x35 {
        return Vec::new();
    }

    let first_byte = 24usize;
    let end_byte = fi as usize;
    if end_byte < first_byte {
        return Vec::new();
    }
    let num_bits = end_byte - first_byte;

    let (packet, fpos) = manchester_decode_at(&bytes, first_byte, num_bits);
    let man_errors = num_bits as isize - (fpos as isize - first_byte as isize - 2);
    if man_errors != 0 {
        return Vec::new();
    }

    let Some(msg) = cm921_parse_msg(&packet) else {
        return Vec::new();
    };

    let mut ids = String::new();
    for (i, id) in msg
        .device_ids
        .iter()
        .enumerate()
        .take(usize::from(msg.num_device_ids))
    {
        if i != 0 {
            ids.push(' ');
        }
        ids.push_str(&format!("{:02x}{:02x}{:02x}", id[0], id[1], id[2]));
    }

    let mut d = make("Honeywell-CM921")
        .device(ids.clone())
        .extra("ids", ids);

    let command = msg.command;
    let len = msg.payload.len();

    match command {
        0x1030 => {
            if len != 16 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else {
                d = d.extra("zone_idx", format!("{:02x}", msg.payload[0]));
                for i in 0..5 {
                    let p = msg.payload[1 + 3 * i];
                    let value = msg.payload[1 + 3 * i + 2];
                    match p {
                        0xc8 => d = d.extra("max_flow_temp", value.to_string()),
                        0xc9 => d = d.extra("pump_run_time", value.to_string()),
                        0xca => d = d.extra("actuator_run_time", value.to_string()),
                        0xcb => d = d.extra("min_flow_temp", value.to_string()),
                        0xcc => {}
                        _ => {}
                    }
                }
            }
        }
        0x313f => {
            if len != 1 && len != 9 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else if len == 1 {
                d = d.extra("time_request", msg.payload[0].to_string());
            } else {
                let second = msg.payload[2];
                let minute = msg.payload[3];
                let hour = msg.payload[4] & 0x1f;
                let day = msg.payload[5];
                let month = msg.payload[6];
                let year = (u16::from(msg.payload[7]) << 8) | u16::from(msg.payload[8]);
                d = d.extra(
                    "datetime",
                    format!("{hour:02}:{minute:02}:{second:02} {day:02}-{month:02}-{year:04}"),
                );
            }
        }
        0x0008 => {
            if len != 2 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else {
                d = d.extra("domain_id", msg.payload[0].to_string()).extra(
                    "demand",
                    format!("{:.3}", f64::from(msg.payload[1]) / 200.0),
                );
            }
        }
        0x3ef0 => {
            if len != 3 && len != 6 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else if len == 3 {
                d = d.extra(
                    "status",
                    format!("{:.3}", f64::from(msg.payload[1]) / 200.0),
                );
            } else {
                d = d
                    .extra(
                        "boiler_modulation_level",
                        format!("{:.3}", f64::from(msg.payload[1]) / 200.0),
                    )
                    .extra("flame_status", msg.payload[3].to_string());
            }
        }
        0x2309 => {
            if len != 3 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else {
                let setpoint =
                    f64::from((u16::from(msg.payload[1]) << 8) | u16::from(msg.payload[2])) / 100.0;
                d = d
                    .extra("zone", msg.payload[0].to_string())
                    .reading(IsmQuantity::TempC, setpoint)
                    .extra("setpoint", format!("{setpoint:.2}"));
            }
        }
        0x1100 => {
            if len != 5 && len != 8 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else {
                d = d
                    .extra("domain_id", msg.payload[0].to_string())
                    .extra(
                        "cycle_rate",
                        format!("{:.2}", f64::from(msg.payload[1]) / 4.0),
                    )
                    .extra(
                        "minimum_on_time",
                        format!("{:.2}", f64::from(msg.payload[2]) / 4.0),
                    )
                    .extra(
                        "minimum_off_time",
                        format!("{:.2}", f64::from(msg.payload[3]) / 4.0),
                    );
                if len == 8 {
                    let band =
                        f64::from((u16::from(msg.payload[5]) << 8) | u16::from(msg.payload[6]))
                            / 100.0;
                    d = d.extra("proportional_band_width", format!("{band:.2}"));
                }
            }
        }
        0x0009 => {
            if len != 3 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else {
                let failsafe_mode = match msg.payload[1] {
                    0 => "off",
                    1 => "20-80",
                    _ => "unknown",
                };
                d = d
                    .extra("device_number", msg.payload[0].to_string())
                    .extra("failsafe_mode", failsafe_mode);
            }
        }
        0x3b00 => {
            if len != 2 {
                d = d.extra("unknown", format!("{command:04x}"));
            } else {
                d = d
                    .extra("domain_id", msg.payload[0].to_string())
                    .extra("state", format!("{:.3}", f64::from(msg.payload[1]) / 200.0));
            }
        }
        0x30c9 => {
            let num_zones = len / 3;
            for i in 0..num_zones {
                let zone = msg.payload[3 * i];
                let temp = i16::from_be_bytes([msg.payload[3 * i + 1], msg.payload[3 * i + 2]]);
                d = d.extra(
                    &format!("temperature (zone {zone})"),
                    format!("{:.2}", f64::from(temp) / 100.0),
                );
            }
        }
        0x1fd4 => {
            let ticker = (u16::from(pay(&msg.payload, 1)) << 8) | u16::from(pay(&msg.payload, 2));
            d = d.extra("ticker", ticker.to_string());
        }
        0x3150 => {
            d = d
                .extra("zone", pay(&msg.payload, 0).to_string())
                .extra("heat_demand", pay(&msg.payload, 1).to_string());
        }
        _ => {
            d = d.extra("unknown", format!("{command:04x}"));
        }
    }

    vec![d
        .extra("mic", "CHECKSUM")
        .raw(&packet.extract(0, (packet.bits / 8) * 8))]
}

// ---------------------------------------------------------------------------
// insteon.c — Insteon RF
// ---------------------------------------------------------------------------
/// `gen_crc`: XOR-fold of the first nine packet bytes.
fn insteon_crc(dat: &[u8]) -> u8 {
    let mut r = 0u8;
    for &byte in dat.iter().take(9) {
        r ^= byte;
        r ^= ((r ^ r.wrapping_shl(1)) & 0x0f) << 4;
    }
    r
}

/// `gen_ext_crc`: two's complement of the sum of the command data bytes.
fn insteon_ext_crc(dat: &[u8]) -> u8 {
    let mut r = 0u8;
    for &byte in dat.iter().take(22).skip(7) {
        r = r.wrapping_add(byte);
    }
    (!r).wrapping_add(1)
}

fn insteon_packet(row: &BitRow, start: usize) -> Option<Decoded> {
    const MSG_TYPES: [&str; 8] = [
        "Direct Message",
        "ACK of Direct Message",
        "Group Cleanup Direct Message",
        "ACK of Group Cleanup Direct Message",
        "Broadcast Message",
        "NAK of Direct Message",
        "Group Broadcast Message",
        "NAK of Group Cleanup Direct Message",
    ];

    let mut start_pos = start + 7;

    let (i_bits, next_pos) = manchester_decode_at(row, start_pos, 5);
    let pkt_i = reverse8(get_byte(&i_bits, 0));
    let (d_bits, _) = manchester_decode_at(row, next_pos, 8);
    let pkt_d = reverse8(get_byte(&d_bits, 0));

    let mut results: Vec<u8> = vec![pkt_d];

    // Should always be 31 (0b11111) in the first block of the packet.
    if pkt_i != 31 {
        return None;
    }

    // There should be two high bits '11' between packets.
    if row.get_bit(start_pos + 26) != 1 || row.get_bit(start_pos + 27) != 1 {
        return None;
    }

    let extended = results[0] & 0x10 != 0;
    let (min_pkt_len, max_pkt_len) = if extended {
        (23usize, 32usize)
    } else {
        (10usize, 13usize)
    };

    let mut prev_i: u8 = 33;
    for _ in 1..max_pkt_len {
        start_pos += 28;

        let (i_bits, next_pos) = manchester_decode_at(row, start_pos, 5);
        let (d_bits, after) = manchester_decode_at(row, next_pos, 8);

        if after != start_pos + 26 {
            break;
        }

        let pkt_i = reverse8(get_byte(&i_bits, 0));
        let pkt_d = reverse8(get_byte(&d_bits, 0));

        results.push(pkt_d);

        // The packet index should decrement.
        if pkt_i < prev_i {
            prev_i = pkt_i;
        } else {
            return None;
        }
    }

    if results.len() < min_pkt_len {
        return None;
    }

    let crc_val = if extended {
        insteon_ext_crc(&results)
    } else {
        insteon_crc(&results)
    };
    if results[min_pkt_len - 1] != crc_val {
        return None;
    }

    let to_addr = format!("{:02X}{:02X}{:02X}", results[3], results[2], results[1]);
    let from_addr = format!("{:02X}{:02X}{:02X}", results[6], results[5], results[4]);

    let cmd_bytes = &results[7..min_pkt_len - 1];
    let cmd_str: String = cmd_bytes.iter().map(|v| format!("{v:02X} ")).collect();
    let payload: String = results.iter().map(|v| format!("{v:02X}")).collect();
    let formatted = format!(
        "{:02X} : {} : {} : {} {:02X}",
        results[0],
        to_addr,
        from_addr,
        cmd_str,
        results[min_pkt_len - 1]
    );

    let hopsmax = results[0] & 0x03;
    let hopsleft = (results[0] >> 2) & 0x03;
    let pkt_type = (results[0] >> 5) & 0x07;
    let msg_str = MSG_TYPES[usize::from(pkt_type)];

    let cmd_dat = format!(
        "[{}]",
        cmd_bytes
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );

    Some(
        make("Insteon")
            .device(from_addr.clone())
            .extra("from_id", from_addr)
            .extra("to_id", to_addr)
            .extra("msg_type", pkt_type.to_string())
            .extra("msg_str", msg_str)
            .extra("extended", u8::from(extended).to_string())
            .extra("hopsmax", hopsmax.to_string())
            .extra("hopsleft", hopsleft.to_string())
            .extra("formatted", formatted)
            .extra("mic", "CRC")
            .extra("payload", payload)
            .extra("cmd_dat", cmd_dat)
            .raw(&results),
    )
}

pub fn insteon(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 2] = [0xce, 0xaa];
    const PREAMBLE_BITS: usize = 16;
    const PACKET_MIN: usize = 10;
    const PACKET_MIN_BITS: usize = PACKET_MIN * 28 + 2;

    let mut inverted = bb.clone();
    for row in &mut inverted.rows {
        row.invert();
    }

    let mut out = Vec::new();

    for row in &inverted.rows {
        if row.bits < PACKET_MIN_BITS {
            continue;
        }

        let mut bit_index = 0usize;
        loop {
            if row.bits.saturating_sub(bit_index) < PACKET_MIN_BITS {
                break;
            }

            let Some(found) = find_pattern_from(row, &PREAMBLE, PREAMBLE_BITS, bit_index) else {
                break;
            };
            if found >= row.bits {
                break;
            }

            if let Some(d) = insteon_packet(row, found) {
                out.push(d);
                bit_index = found + PACKET_MIN_BITS;
            } else {
                bit_index = found + PREAMBLE_BITS;
            }
        }
    }

    out
}

// ---------------------------------------------------------------------------
// elv.c — ELV WS 2000
// ---------------------------------------------------------------------------
/// `AD_POP`: read `bits` bits LSB-first starting at bit position `bit`.
fn ad_pop(row: &BitRow, bits: usize, bit: usize) -> u8 {
    let mut val = 0u8;
    for i in 0..bits {
        if row.get_bit(bit + i) != 0 {
            val |= 1u8 << i;
        }
    }
    val
}

pub fn elv_ws2000(bb: &BitBuffer) -> Vec<Decoded> {
    const TYPES: [&str; 8] = [
        "!AS3",
        "AS2000/ASH2000/S2000/S2001A/S2001IA/ASH2200/S300IA",
        "!S2000R",
        "!S2000W",
        "S2001I/S2001ID",
        "!S2500H",
        "!Pyrano",
        "KS200/KS300",
    ];
    const LENGTH: [usize; 9] = [5, 8, 5, 8, 12, 9, 8, 14, 8];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let mut dec = [0u8; 16];
    let mut bit = 11usize; // preamble

    dec[0] = ad_pop(row, 4, bit);
    bit += 4;
    if ad_pop(row, 1, bit) == 0 {
        return Vec::new();
    }
    bit += 1;
    let mut check_calculated = dec[0];
    let mut sum_calculated = dec[0];

    // `length[dec[0]]` is used unchecked upstream; a nibble above 8 would be
    // an out-of-bounds read there, so stop instead.
    let Some(&length) = LENGTH.get(usize::from(dec[0])) else {
        return Vec::new();
    };

    for slot in dec.iter_mut().take(length + 1).skip(1) {
        *slot = ad_pop(row, 4, bit);
        bit += 4;
        if ad_pop(row, 1, bit) == 0 {
            return Vec::new();
        }
        bit += 1;
        check_calculated ^= *slot;
        sum_calculated = sum_calculated.wrapping_add(*slot);
    }

    if check_calculated != 0 {
        return Vec::new();
    }

    let sum_received = ad_pop(row, 4, bit);
    sum_calculated = sum_calculated.wrapping_add(5) & 0x0f;
    if sum_received != sum_calculated {
        return Vec::new();
    }

    let subtype = TYPES.get(usize::from(dec[0])).copied().unwrap_or("?");
    let code = dec[1] & 7;
    let sign = if dec[1] & 8 != 0 { -1.0 } else { 1.0 };
    let temp = sign * (f64::from(dec[4]) * 10.0 + f64::from(dec[3]) + f64::from(dec[2]) * 0.1);
    let mut humidity = f64::from(dec[7]) * 10.0 + f64::from(dec[6]) + f64::from(dec[5]) * 0.1;
    let mut pressure = 0i32;
    let mut is_ksx00 = false;
    let mut it_rains = 0i32;
    let mut wind = 0.0f64;
    let mut rainsum = 0i32;
    let mut unknown = 0i32;

    if dec[0] == 4 {
        pressure = 200 + i32::from(dec[10]) * 100 + i32::from(dec[9]) * 10 + i32::from(dec[8]);
    }
    if dec[0] == 7 {
        is_ksx00 = true;
        it_rains = i32::from(dec[1] & 2 != 0);
        humidity = f64::from(dec[6]) * 10.0 + f64::from(dec[5]);
        wind = f64::from(dec[9]) * 10.0 + f64::from(dec[8]) + f64::from(dec[7]) * 0.1;
        rainsum = (i32::from(dec[12]) << 8) + (i32::from(dec[11]) << 4) + i32::from(dec[10]);
        unknown = i32::from(dec[13]);
    }

    let mut d = make("ELV-WS2000")
        .device(code.to_string())
        .extra("subtype", subtype)
        .reading(IsmQuantity::TempC, temp)
        .reading(IsmQuantity::HumidityPct, humidity);

    if pressure != 0 {
        d = d
            .reading(IsmQuantity::PressureHpa, f64::from(pressure))
            .extra("pressure_hPa", pressure.to_string());
    }
    if is_ksx00 {
        d = d
            .reading(IsmQuantity::WindAvgMs, wind / 3.6)
            .extra("wind_avg_km_h", format!("{wind:.1}"))
            .extra("rain_count", rainsum.to_string())
            .reading(IsmQuantity::RainMm, f64::from(rainsum) * 0.295)
            .extra("is_raining", it_rains.to_string())
            .extra("unknown", unknown.to_string());
    }

    vec![d]
}

// ---------------------------------------------------------------------------
// Registry entries
// ---------------------------------------------------------------------------
pub fn entries() -> Vec<Protocol> {
    vec![
        // ge_coloreffects.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 450.0)
            },
            ge_coloreffects,
        ),
        // govee_h5112.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 25.0,
                ..OokSpec::pcm(100.0, 0.0, 2000.0)
            },
            govee_h5112,
        ),
        // govee_h5310.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 25.0,
                ..OokSpec::pcm(100.0, 0.0, 2000.0)
            },
            govee_h5310,
        ),
        // hanwell_ml4000.c: FSK_PULSE_PWM (disabled upstream)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                sync_us: 3000.0,
                ..OokSpec::pwm(1000.0, 2000.0, 0.0, 10000.0)
            },
            hanwell_ml4000,
        ),
        // holman_ws5029.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 25.0,
                ..OokSpec::pcm(100.0, 0.0, 19200.0)
            },
            holman_ws5029pcm,
        ),
        // holman_ws5029.c: FSK_PULSE_PWM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 244.0,
                ..OokSpec::pwm(488.0, 976.0, 2000.0, 6000.0)
            },
            holman_ws5029pwm,
        ),
        // holman_ws5029.c: OOK_PULSE_PWM (BIOWIN 270208)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 244.0,
                ..OokSpec::pwm(488.0, 976.0, 2000.0, 6000.0)
            },
            holman_ws5029pwm_ook,
        ),
        // honeywell_cm921.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 5.0,
                ..OokSpec::pcm(26.0, 0.0, 2000.0)
            },
            honeywell_cm921,
        ),
        // insteon.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 15.0,
                ..OokSpec::pcm(110.0, 500.0, 1000.0)
            },
            insteon,
        ),
        // elv.c: OOK_PULSE_PWM (elv_ws2000, disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 183.0,
                ..OokSpec::pwm(366.0, 854.0, 0.0, 1000.0)
            },
            elv_ws2000,
        ),
    ]
}
