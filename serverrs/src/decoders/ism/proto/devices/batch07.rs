//! Batch 7 of the native rtl_433 device port.
//!
//! These are the `geevon` … `universalfanctrl` decoders from the upstream
//! device list. Each function follows the corresponding `src/devices/*.c`
//! callback closely; the section comments name the upstream file. Disabled
//! upstream devices are ported too, since the registry does not model the
//! `.disabled` flag.
//!
//! Every device in this batch uses OOK pulse-width slicing, so the registry
//! rows are plain `Protocol::ook` entries.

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

/// rtl_433's `add_nibbles` (`bit_util.c`).
fn add_nibbles(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .map(|b| u32::from(b >> 4) + u32::from(b & 0x0F))
        .sum()
}

/// rtl_433's `bitbuffer_find_repeated_prefix`.
fn repeated_prefix(bb: &BitBuffer, min_repeats: usize, min_bits: usize) -> Option<&BitRow> {
    bb.rows.iter().find(|row| {
        row.bits >= min_bits
            && bb
                .rows
                .iter()
                .filter(|other| prefix_matches(row, other, min_bits))
                .count()
                >= min_repeats
    })
}

/// `bitbuffer_compare_rows` with a non-zero `max_bits`: a prefix comparison,
/// or a full comparison when either row is shorter than the prefix.
fn prefix_matches(a: &BitRow, b: &BitRow, max_bits: usize) -> bool {
    if a.bits < max_bits || b.bits < max_bits {
        return a.bits == b.bits && a.bytes == b.bytes;
    }
    a.extract(0, max_bits) == b.extract(0, max_bits)
}

/// rtl_433's `lfsr_digest8_reverse`: bytes last-to-first, bits MSB-to-LSB.
///
/// This is *not* `lfsr_digest8_reflect` — that one walks the bits LSB-first and
/// rolls the key the other way, and the two disagree on real payloads.
fn lfsr_digest8_reverse(message: &[u8], gen: u8, key: u8) -> u8 {
    let mut sum = 0u8;
    let mut key = key;
    for &data in message.iter().rev() {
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

/// The `%02x%02x…` "code" string the upstream decoders put next to the fields.
fn code_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// geevon.c — Geevon TX16-3 temperature/humidity sensor
// ---------------------------------------------------------------------------
pub fn geevon_tx16(bb: &BitBuffer) -> Vec<Decoded> {
    // Inverting every row would leave the repeated-prefix search unchanged, so
    // it runs on the raw rows and only the chosen row is inverted.
    let min_repeats = if bb.rows.len() > 5 { 5 } else { 3 };
    let Some(row) = repeated_prefix(bb, min_repeats, 72) else {
        return Vec::new();
    };
    if row.bits != 73 {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();
    let b = row_bytes(&inv, 9);

    if b[5] != 0xAA || b[6] != 0x55 || b[7] != 0xAA {
        return Vec::new();
    }
    if crc8(0x31, 0x7B, &b[..9]) != 0 {
        return Vec::new();
    }

    let battery_low = b[1] >> 7;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let temp_raw = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);
    let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;
    let humidity = b[4];

    vec![make("Geevon-TX163")
        .device(b[0].to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .extra("channel", channel.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// geevon_tx19.c — Geevon TX19-1 temperature/humidity sensor
// ---------------------------------------------------------------------------
pub fn geevon_tx19(bb: &BitBuffer) -> Vec<Decoded> {
    let min_repeats = if bb.rows.len() > 5 { 5 } else { 3 };
    let Some(row) = repeated_prefix(bb, min_repeats, 72) else {
        return Vec::new();
    };
    if row.bits != 73 {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();
    let b = row_bytes(&inv, 9);

    if b[5] != 0xAA || b[6] != 0x55 || b[7] != 0xAA {
        return Vec::new();
    }
    if lfsr_digest8_reverse(&b[..8], 0x98, 0x25) != b[8] {
        return Vec::new();
    }

    let battery_low = b[1] >> 7;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let temp_raw = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);
    let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;
    let humidity = b[4];

    vec![make("Geevon-TX191")
        .device(b[0].to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .extra("channel", channel.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// homelead_hg9901.c — Homelead HG9901 / Geevon T23033 soil sensor
// ---------------------------------------------------------------------------
pub fn homelead_hg9901(bb: &BitBuffer) -> Vec<Decoded> {
    /// Rough estimate of the lux value for light levels 0 - 8.
    const LUX_ESTIMATE: [i32; 16] = [
        60, 200, 400, 600, 1000, 1500, 2800, 4500, 10000, -1, -1, -1, -1, -1, -1, -1,
    ];

    let Some(row) = repeated_row(bb, 1, 65) else {
        return Vec::new();
    };
    let row_len = row.bits;
    if row_len > 65 + 8 {
        return Vec::new();
    }

    // Find the 0x55aa preamble; the upstream decoder only checks that a full
    // 65-bit frame still fits after it.
    let Some(pos) = row.find_pattern(&[0x55, 0xAA], 16) else {
        return Vec::new();
    };
    if pos + 65 > row_len {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();
    let b = row_bytes(&inv, 8);

    let chk = (b[7] & 0xF0) >> 4;
    let sum = (add_nibbles(&b[..7]) & 0x0F) as u8;
    if sum != chk {
        return Vec::new();
    }

    let id = (u16::from(b[2]) << 8) | u16::from(b[3]);
    let moisture = b[4];
    let t_sign = (b[5] & 0x80) >> 7;
    let temperature = i32::from(b[5] & 0x7F);
    let temperature = if t_sign != 0 { -temperature } else { temperature };
    let sequence = (b[6] & 0xC0) >> 6;
    let batt_lvl = (b[6] & 0x30) >> 4;
    let light_lvl = b[6] & 0x0F;
    let light_lux = LUX_ESTIMATE[usize::from(light_lvl)];

    let mut d = make("Homelead-HG9901")
        .device(format!("{id:04X}"))
        .extra("battery_ok", bool_int(batt_lvl > 1))
        .extra("battery_pct", (100 * u32::from(batt_lvl) / 3).to_string())
        .reading(IsmQuantity::TempC, f64::from(temperature))
        .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
        .extra("light_lvl", light_lvl.to_string());
    if light_lux >= 0 {
        d = d.reading(IsmQuantity::LuxLx, f64::from(light_lux));
    } else {
        d = d.extra("light_lux", light_lux.to_string());
    }

    vec![d
        .extra("sequence", sequence.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// govee.c — Govee Water Leak Detector H5054 (first-generation payload)
// ---------------------------------------------------------------------------
pub fn govee(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 3 {
        return Vec::new();
    }
    let Some(row) = repeated_row(bb, 3, 48) else {
        return Vec::new();
    };
    if row.bits > 48 {
        return Vec::new();
    }

    // The "code" field is the received (non-inverted) frame.
    let raw_code = row_bytes(row, 6);

    let mut inv = row.clone();
    inv.invert();
    let b = row_bytes(&inv, 6);

    if (b[0] | b[1] | b[2] | b[3] | b[4]) == 0 {
        return Vec::new();
    }
    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    if id == 0xFFFF {
        return Vec::new();
    }
    if b[5] == 0 {
        return Vec::new();
    }

    let event_type = b[2] & 0x0F;
    let event_raw = (u16::from(b[2]) << 8) | u16::from(b[3]);
    if event_raw == 0xFFFF {
        return Vec::new();
    }

    let parity = (b[5] >> 1) & 0x0F;
    let mut chk = xor_bytes(&b[..5]);
    chk = (chk >> 4) ^ (chk & 0x0F);
    if chk != parity {
        return Vec::new();
    }

    // Only valid for event nibble 0xc.
    let battery = if event_type == 0xC { b[3] } else { 0 };
    let battery_mv = 1800 + 12 * i32::from(battery);

    let event = event_raw & 0x0FFF;
    let (model, event_str, wet) = if event == 0x0AFA {
        ("Govee-Water", "Button Press", 0)
    } else if event == 0x0BFB {
        ("Govee-Water", "Water Leak", 1)
    } else if event_type == 0xC {
        ("Govee-Water", "Battery Report", -1)
    } else if event == 0x0DFD {
        ("Govee-Water", "Heartbeat", -1)
    } else if event == 0x0E7F {
        ("Govee-Contact", "Open", -1)
    } else {
        ("Govee-Water", "Unknown", -1)
    };

    let mut d = make(model)
        .device(id.to_string())
        .extra("event", event_str);
    if battery != 0 {
        d = d
            .reading(IsmQuantity::BatteryPct, f64::from(battery))
            .extra("battery_mV", battery_mv.to_string());
    }
    if wet >= 0 {
        d = d.extra("detect_wet", wet.to_string());
    }

    vec![d
        .extra("code", code_hex(&raw_code))
        .extra("mic", "PARITY")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// govee.c — Govee Water Leak Detector H5054 (CRC-16 payload)
// ---------------------------------------------------------------------------
pub fn govee_h5054(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 3 {
        return Vec::new();
    }
    let Some(row) = repeated_row(bb, 3, 48) else {
        return Vec::new();
    };
    if row.bits > 48 {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();
    let b = row_bytes(&inv, 6);

    if crc16(0x1021, 0x1D0F, &b[..6]) != 0 {
        return Vec::new();
    }

    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let event = b[2] & 0x0F;
    let event_data = b[3];

    let (event_str, wet, leak_num, battery): (&str, i32, i32, i32) = match event {
        0x0 => ("Button Press", 0, -1, -1),
        0x1 => ("Battery Report", -1, -1, i32::from(event_data)),
        0x2 => ("Water Leak", 1, i32::from(event_data), -1),
        _ => ("Unknown", -1, -1, -1),
    };

    let mut d = make("Govee-Water")
        .device(id.to_string())
        .extra("event", event_str);
    if battery >= 0 {
        d = d
            .reading(IsmQuantity::BatteryPct, f64::from(battery))
            .extra("battery_mV", (1800 + 12 * battery).to_string());
    }
    if wet >= 0 {
        d = d.extra("detect_wet", wet.to_string());
    }
    if leak_num >= 0 {
        d = d.extra("leak_num", leak_num.to_string());
    }

    vec![d.extra("mic", "CRC").raw(&b)]
}

// ---------------------------------------------------------------------------
// kerui.c — Kerui PIR / contact / water-leak sensors
// ---------------------------------------------------------------------------
pub fn kerui(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 9, 25) else {
        return Vec::new();
    };
    if row.bits != 25 {
        return Vec::new();
    }

    let mut b = row_bytes(row, 3);
    if b[0] == 0 && b[1] == 0 && b[2] == 0 {
        return Vec::new();
    }

    // Inverted bits: short pulse is 0, long pulse is 1.
    for v in &mut b {
        *v = !*v;
    }

    let id = (u32::from(b[0]) << 12) | (u32::from(b[1]) << 4) | u32::from(b[2] >> 4);
    let cmd = b[2] & 0x0F;

    let state = match cmd {
        0xA => "motion",
        0xE => "open",
        0x7 => "close",
        0xB => "tamper",
        0x5 => "water",
        0xF => "battery",
        _ => return Vec::new(),
    };

    let mut d = make("Kerui-Security")
        .device(format!("{id:#x}"))
        .extra("cmd", format!("{cmd:#x}"));
    d = match cmd {
        0xA => d.extra("motion", "1"),
        0xE => d.extra("opened", "1"),
        0x7 => d.extra("opened", "0"),
        0xB => d.extra("tamper", "1"),
        0x5 => d.extra("water", "1"),
        0xF => d.extra("battery_ok", "0"),
        _ => d,
    };

    vec![d.extra("state", state).raw(&b)]
}

// ---------------------------------------------------------------------------
// martec_mplcd.c — Martec MPLCD ceiling fan remote
// ---------------------------------------------------------------------------
pub fn martec_mplcd(bb: &BitBuffer) -> Vec<Decoded> {
    const SPEED_NAMES: [&str; 4] = ["off", "high", "medium", "low"];

    let Some(row) = repeated_row(bb, 2, 22) else {
        return Vec::new();
    };
    if row.bits > 22 {
        return Vec::new();
    }

    // 21 bits starting at bit 1, skipping the preamble bit.
    let bytes = row.extract(1, 21);

    let checksum = add_nibbles(&bytes[..2]) & 0x0F;
    let cks = u32::from((bytes[2] >> 3) & 0x0F);
    if checksum != cks {
        return Vec::new();
    }

    // The 4-bit checksum is trivially satisfied by an all-zero payload.
    if bytes[0] == 0 && bytes[1] == 0 {
        return Vec::new();
    }

    let channel = reverse_bits(u64::from((!bytes[0] >> 1) & 0x0F), 4) as u8;
    let mut dimmer = i32::from(bytes[0] & 0x01) << 6;
    dimmer += i32::from((bytes[1] >> 2) & 0x3F);
    // Dimmer ranges from 1 to 41 with 1 being full brightness.
    if dimmer > 0 {
        dimmer = 42 - dimmer;
    }
    let speed = bytes[1] & 0x03;

    vec![make("Martec-MPLCD")
        .device(channel.to_string())
        .extra("dimmer", dimmer.to_string())
        .extra("speed", SPEED_NAMES[usize::from(speed)])
        .extra("mic", "CHECKSUM")
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// opus_xt300.c — Opus/Imagintronix XT300 soil moisture sensor
// ---------------------------------------------------------------------------
pub fn opus_xt300(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();

    for row in &bb.rows {
        if row.bits != 48 {
            continue;
        }
        let b = row_bytes(row, 6);

        if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
            continue;
        }

        if b[0] != 0xFF && ((b[1] | 0x01) & 0xFD) == 0x55 {
            continue;
        }

        let chk = (add_bytes(&b[1..5]) & 0xFF) as u8;
        if chk != 0 && chk != b[5] {
            continue;
        }

        let channel = b[1] & 0x03;
        let temp = i32::from(b[3]) - 40;
        let moisture = b[2];

        if temp > 100 || moisture > 101 {
            continue;
        }

        out.push(
            make("Opus-XT300")
                .extra("channel", channel.to_string())
                .reading(IsmQuantity::TempC, f64::from(temp))
                .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
                .extra("mic", "CHECKSUM")
                .raw(&b),
        );
    }

    out
}

// ---------------------------------------------------------------------------
// paradox_magellan.c — Paradox Magellan security sensors
// ---------------------------------------------------------------------------
pub fn paradox_magellan(bb: &BitBuffer) -> Vec<Decoded> {
    // The data row follows the start (sync) pulse; in the upstream slicer that
    // is tracked by `syncs_before_row`, which the native `BitBuffer` does not
    // model. A row after the first one is the equivalent condition here.
    for idx in 1..bb.rows.len() {
        let row = &bb.rows[idx];
        let pre_row = &bb.rows[idx - 1];

        if row.bits != 32 && row.bits != 33 {
            continue;
        }
        let pre = pre_row.bits;
        if pre < 10 {
            continue;
        }

        // At least 10 preamble bits, all 1.
        let p = pre_row.extract(pre - 10, 10);
        if p[0] != 0xFF || (p[1] & 0xC0) != 0xC0 {
            continue;
        }

        let b = row.extract(0, 32);
        if b[0] == 0 && b[1] == 0 && b[2] == 0 {
            continue;
        }
        if crc8(0x31, 0x00, &b[..3]) != b[3] {
            continue;
        }

        let id = (u16::from(reverse8(b[1])) << 8) | u16::from(reverse8(b[0]));
        let event = reverse8(b[2]);
        let typ = event >> 4;
        let state = event & 0x0F;

        let subtype = match typ {
            1 => "door",
            2 => "motion",
            3 => "smoke",
            4..=7 => "remote",
            _ => "",
        };
        let sensor = (1..=3).contains(&typ);

        let mut d = make("Paradox-Magellan").device(format!("{id:04x}"));
        if !subtype.is_empty() {
            d = d.extra("subtype", subtype);
        }
        d = d.extra("event", format!("{event:02x}"));
        if sensor && state <= 3 {
            d = d
                .extra("alarm", (state & 1).to_string())
                .extra("tamper", ((state >> 1) & 1).to_string());
        }
        if state == 0x9 || state == 0xA {
            d = d.extra("battery_ok", bool_int(state == 0xA));
        }

        return vec![d.extra("mic", "CRC").raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// regency_fan.c — Regency ceiling fan remote
// ---------------------------------------------------------------------------
pub fn regency_fan(bb: &BitBuffer) -> Vec<Decoded> {
    const COMMAND_NAMES: [&str; 16] = [
        "invalid",
        "fan_speed",
        "fan_speed",
        "invalid",
        "light_intensity",
        "light_delay",
        "fan_direction",
        "invalid",
        "invalid",
        "invalid",
        "invalid",
        "invalid",
        "invalid",
        "invalid",
        "invalid",
        "invalid",
    ];

    let mut inverted = BitBuffer {
        rows: bb.rows.clone(),
    };
    for row in &mut inverted.rows {
        row.invert();
    }

    // Require 4 identical repeats instead of decoding every row, to reject
    // coincidental collisions with unrelated devices.
    let Some(row) = repeated_row(&inverted, 4, 21) else {
        return Vec::new();
    };
    if row.bits != 21 {
        return Vec::new();
    }

    // Row is 1 start bit + 20 data bits; the last 4 bits are zero-padded so
    // the reflected third byte holds just the checksum nibble.
    let mut bytes = row.extract(1, 20);
    reflect_bytes(&mut bytes);

    let checksum = add_nibbles(&bytes[..2]) & 0x0F;
    if checksum != u32::from(bytes[2]) {
        return Vec::new();
    }

    let command = bytes[0] >> 4;
    let channel = !bytes[0] & 0x0F;
    let value = bytes[1];

    let value_string = match command {
        1 => "stop".to_string(),
        2 => {
            if !(0x01..=0x07).contains(&value) {
                return Vec::new();
            }
            format!("speed {value}")
        }
        4 => {
            if value > 0xC3 {
                return Vec::new();
            }
            format!("{value} %")
        }
        5 => match value {
            0x00 => "off".to_string(),
            0x01 => "on".to_string(),
            _ => return Vec::new(),
        },
        6 => match value {
            0x07 => "clockwise".to_string(),
            0x83 => "counter-clockwise".to_string(),
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };

    vec![make("Regency-Remote")
        .extra("channel", channel.to_string())
        .extra("command", COMMAND_NAMES[usize::from(command)])
        .extra("value", value_string)
        .extra("mic", "CHECKSUM")
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// shenzhen_wale_wl_th6r.c — Shenzhen Wale WL-TH6R temperature/humidity sensor
// ---------------------------------------------------------------------------
pub fn shenzhen_wale_wl_th6r(bb: &BitBuffer) -> Vec<Decoded> {
    const BITS_PER_ROW: usize = 72;
    const BYTES_PER_ROW: usize = 9;
    const DATA_BYTES_PER_ROW: usize = 7;

    let Some(row) = repeated_prefix(bb, 2, BITS_PER_ROW) else {
        return Vec::new();
    };
    if row.bits > BITS_PER_ROW + 1 {
        return Vec::new();
    }

    let mut b = row_bytes(row, BYTES_PER_ROW);

    // Invert just the bits in this row.
    for v in &mut b {
        *v = !*v;
    }

    // Dewhiten the data: the eighth byte is the whitening byte.
    let whitening = b[7];
    for v in &mut b[..DATA_BYTES_PER_ROW] {
        *v ^= whitening;
    }

    let xor = xor_bytes(&b[..DATA_BYTES_PER_ROW]);
    let sum = add_bytes(&b[..DATA_BYTES_PER_ROW]);
    let mic = 0xA5 ^ u32::from(xor) ^ (sum & 0xFF) ^ (sum >> 8);
    if u32::from(b[8]) != mic {
        return Vec::new();
    }

    // int16_t starting in b[3], multiples of 0.1 °C.
    let temp_raw = i16::from_be_bytes([b[3], b[4]]);
    let temp_c = f64::from(temp_raw) * 0.1;
    if !(-20.0..=60.0).contains(&temp_c) {
        return Vec::new();
    }

    let humidity_pct = b[5];
    if humidity_pct > 127 {
        return Vec::new();
    }

    let sensor_id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let battery_pct = b[6];
    let pairing = b[7] >> 7;
    let cycle = if b[7] & 0x40 != 0 {
        0x40
    } else {
        b[7] & 0x3F
    };

    let mut d = make("WL-TH6R")
        .device(format!("{sensor_id:06X}"))
        .extra("battery_pct", battery_pct.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity_pct))
        .extra("cycle", cycle.to_string());
    // The mobile app sends a low battery notification below 20%.
    if battery_pct < 20 {
        d = d.extra("battery_ok", "0");
    }
    if pairing != 0 {
        d = d.extra("pairing", pairing.to_string());
    }

    vec![d.extra("mic", "CHECKSUM").raw(&b)]
}

// ---------------------------------------------------------------------------
// tr_502msv.c — TR-502MSV remote smart socket controller
// ---------------------------------------------------------------------------
pub fn tr_502msv(bb: &BitBuffer) -> Vec<Decoded> {
    const COMMANDS: [&str; 4] = ["OFF", "BRIGHT", "ON", "DIM"];
    const SOCKETS: [&str; 5] = ["1", "3", "2", "4", "ALL"];

    if bb.rows.len() != 1 || bb.rows[0].bits != 21 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let b = row_bytes(row, 3);

    if b[0] & 0x80 == 0 {
        return Vec::new(); // preamble bit
    }
    if b[2] & 0x20 != 0 {
        return Vec::new(); // reserved bit
    }

    let device_id = ((u32::from(b[0]) & 0x7F) << 5) | u32::from(b[1] >> 3);
    let socket_id = b[1] & 0x07;
    let on_off = (b[2] & 0x80) >> 7;
    let command = (b[2] & 0x40) >> 6;
    let chk1 = (b[2] & 0x10) >> 4;
    let chk0 = (b[2] & 0x08) >> 3;

    let s2 = (socket_id >> 2) & 1;
    let s1 = (socket_id >> 1) & 1;
    let s0 = socket_id & 1;
    if chk1 != (command ^ s2 ^ s0) || chk0 != (on_off ^ s1) {
        return Vec::new();
    }

    let socket_str = if socket_id % 2 == 0 {
        SOCKETS[usize::from(socket_id >> 1)]
    } else if socket_id == 0x7 {
        SOCKETS[4]
    } else {
        return Vec::new();
    };
    let command_str = COMMANDS[usize::from((on_off << 1) | command)];

    vec![make("TR-502MSV")
        .device(device_id.to_string())
        .extra("socket_id", socket_str)
        .extra("command", command_str)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// universalfanctrl.c — Universal (reversible) 24 V fan controller
// ---------------------------------------------------------------------------
pub fn universalfanctrl(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 33) else {
        return Vec::new();
    };

    let b = row_bytes(row, 5);

    if b[4] & 0x80 == 0 {
        return Vec::new(); // fixed trailing bit
    }

    let mut sum = xor_bytes(&b[..4]);
    sum = (sum >> 4) ^ (sum & 0x0F);
    if sum != 0xA {
        return Vec::new();
    }

    let address = (u32::from(b[0]) << 12) + (u32::from(b[1]) << 4) + u32::from(b[2] >> 4);
    let button = ((b[2] & 0x0F) << 1) + ((b[3] & 0x80) >> 7);
    let counter = (b[3] & 0x7F) >> 4;

    let button_str = match button {
        0x19 => "All Off",
        0x17 => "Light On/Off",
        0x1B => "Forward",
        0x0A => "Fan",
        0x0E => "Reverse",
        0x09 => "Fan Off",
        0x0F => "Speed 1",
        0x0D => "Speed 2",
        0x03 => "Speed 3",
        0x15 => "Speed 4",
        0x10 => "Speed 5",
        0x13 => "speed 6",
        0x1D => "1H",
        0x16 => "2H",
        0x06 => "3H",
        _ => "Unknown",
    };

    vec![make("UniFan-24V")
        .device(address.to_string())
        .extra("button", button_str)
        .extra("button_code", button.to_string())
        .extra("counter", counter.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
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

    fn repeated(bytes: &[u8], bits: usize, n: usize) -> BitBuffer {
        BitBuffer {
            rows: (0..n).map(|_| row(bytes, bits)).collect(),
        }
    }

    /// Build a row from bytes whose bits are the logical (post-inversion) frame.
    fn inverted_row(bytes: &[u8], extra_zero_bits: usize) -> BitRow {
        let mut r = BitRow::new();
        for byte in bytes {
            r.push_bits(u32::from(!*byte), 8);
        }
        for _ in 0..extra_zero_bits {
            r.push_bit(0);
        }
        r
    }

    #[test]
    fn kerui_decodes_motion() {
        // After inversion: 12 34 5a -> id 0x12345, cmd 0xa (motion).
        let bb = repeated(&[0xed, 0xcb, 0xa5], 25, 9);
        let out = kerui(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "0x12345");
        assert!(out[0].extra.iter().any(|(k, v)| k == "state" && v == "motion"));
        assert!(out[0].extra.iter().any(|(k, v)| k == "motion" && v == "1"));
    }

    #[test]
    fn universalfan_checks_the_folded_xor() {
        let bb = repeated(&[0x12, 0x34, 0x56, 0x0d, 0x80], 33, 3);
        let out = universalfanctrl(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "74565");
        assert!(out[0].extra.iter().any(|(k, v)| k == "mic" && v == "CHECKSUM"));

        // Flip a payload bit and the folded xor no longer matches 0xa.
        let bad = repeated(&[0x13, 0x34, 0x56, 0x0d, 0x80], 33, 3);
        assert!(universalfanctrl(&bad).is_empty());
    }

    #[test]
    fn tr502msv_validates_the_checksum_bits() {
        // id 0x123, socket 0, on, command 0 -> chk1 = 0, chk0 = 1.
        let bb = BitBuffer {
            rows: vec![row(&[0x89, 0x18, 0x88], 21)],
        };
        let out = tr_502msv(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "291");
        assert!(out[0].extra.iter().any(|(k, v)| k == "command" && v == "ON"));
        assert!(out[0].extra.iter().any(|(k, v)| k == "socket_id" && v == "1"));
    }

    #[test]
    fn govee_h5054_accepts_a_matching_crc16() {
        let mut b = [0x11u8, 0x22, 0x32, 0x05, 0x00, 0x00];
        let crc = crc16(0x1021, 0x1D0F, &b[..4]);
        b[4] = (crc >> 8) as u8;
        b[5] = (crc & 0xFF) as u8;
        let raw: Vec<u8> = b.iter().map(|v| !*v).collect();

        let bb = repeated(&raw, 48, 3);
        let out = govee_h5054(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "4386");
        assert!(out[0].extra.iter().any(|(k, v)| k == "event" && v == "Water Leak"));
        assert!(out[0].extra.iter().any(|(k, v)| k == "leak_num" && v == "5"));
    }

    #[test]
    fn geevon_tx16_checks_the_crc() {
        let mut b = [0x8a, 0x00, 0x2f, 0x30, 0x51, 0xAA, 0x55, 0xAA, 0x00];
        b[8] = crc8(0x31, 0x7B, &b[..8]);

        let bb = BitBuffer {
            rows: (0..5).map(|_| inverted_row(&b, 1)).collect(),
        };
        let out = geevon_tx16(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "138");
        assert!((out[0].readings[0].value - 25.5).abs() < 1e-9);
        assert_eq!(out[0].readings[1].value, 81.0);

        // A single flipped checksum bit has to be rejected.
        let mut bad = b;
        bad[8] ^= 1;
        let bb = BitBuffer {
            rows: (0..5).map(|_| inverted_row(&bad, 1)).collect(),
        };
        assert!(geevon_tx16(&bb).is_empty());
    }

    #[test]
    fn homelead_hg9901_decodes_soil_and_light() {
        let mut b = [0xaa, 0x55, 0x12, 0x34, 0x3e, 0x19, 0x62, 0x00];
        let chk = (add_nibbles(&b[..7]) & 0x0F) as u8;
        b[7] = chk << 4;

        let bb = BitBuffer {
            rows: vec![inverted_row(&b, 1)],
        };
        let out = homelead_hg9901(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "1234");
        assert!((out[0].readings[0].value - 25.0).abs() < 1e-9);
        assert_eq!(out[0].readings[1].value, 62.0);
        assert_eq!(out[0].readings[2].value, 400.0);
        assert!(out[0].extra.iter().any(|(k, v)| k == "battery_pct" && v == "66"));
    }
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // geevon.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                sync_us: 750.0,
                ..OokSpec::pwm(250.0, 500.0, 625.0, 1700.0)
            },
            geevon_tx16,
        ),
        // geevon_tx19.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                sync_us: 750.0,
                ..OokSpec::pwm(250.0, 500.0, 625.0, 1700.0)
            },
            geevon_tx19,
        ),
        // homelead_hg9901.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 307.0,
                ..OokSpec::pwm(432.0, 1228.0, 2000.0, 4500.0)
            },
            homelead_hg9901,
        ),
        // govee.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 235.0,
                ..OokSpec::pwm(440.0, 940.0, 900.0, 9000.0)
            },
            govee,
        ),
        // govee.c: OOK_PULSE_PWM (H5054, CRC-16 payload)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 235.0,
                ..OokSpec::pwm(440.0, 940.0, 900.0, 9000.0)
            },
            govee_h5054,
        ),
        // kerui.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 160.0,
                ..OokSpec::pwm(420.0, 960.0, 1100.0, 9900.0)
            },
            kerui,
        ),
        // martec_mplcd.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 162.0,
                ..OokSpec::pwm(292.0, 648.0, 850.0, 12000.0)
            },
            martec_mplcd,
        ),
        // opus_xt300.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 233.0,
                ..OokSpec::pwm(544.0, 932.0, 10000.0, 31000.0)
            },
            opus_xt300,
        ),
        // paradox_magellan.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                sync_us: 1000.0,
                ..OokSpec::pwm(200.0, 400.0, 0.0, 1000.0)
            },
            paradox_magellan,
        ),
        // regency_fan.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 244.0,
                ..OokSpec::pwm(580.0, 976.0, 8000.0, 14000.0)
            },
            regency_fan,
        ),
        // shenzhen_wale_wl_th6r.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 50.0,
                ..OokSpec::pwm(365.0, 605.0, 780.0, 4000.0)
            },
            shenzhen_wale_wl_th6r,
        ),
        // tr_502msv.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 70.0,
                ..OokSpec::pwm(740.0, 1400.0, 0.0, 84000.0)
            },
            tr_502msv,
        ),
        // universalfanctrl.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 189.0,
                sync_us: 3616.0,
                ..OokSpec::pwm(256.0, 756.0, 8000.0, 8800.0)
            },
            universalfanctrl,
        ),
    ]
}
