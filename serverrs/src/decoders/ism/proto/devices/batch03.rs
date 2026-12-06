//! Batch 3 of the native rtl_433 device port.
//!
//! OOK weather sensors, remote controls and BBQ thermometers. Each function
//! follows the corresponding `src/devices/*.c` callback closely; the section
//! comments name the upstream file.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// Shared bit helpers (the rest of the tree only needs the byte-level ones)
// ---------------------------------------------------------------------------

/// `add_nibbles`: sum of the high and low nibble of every byte.
fn add_nibbles(message: &[u8]) -> u32 {
    message
        .iter()
        .map(|b| u32::from(b >> 4) + u32::from(b & 0x0f))
        .sum()
}

/// `crc4`: MSB-first CRC-4, `polynomial` given in its normal form.
fn crc4(message: &[u8], polynomial: u8, init: u8) -> u8 {
    let mut remainder = u32::from(init) << 4;
    let poly = u32::from(polynomial) << 4;
    for &byte in message {
        remainder ^= u32::from(byte);
        for _ in 0..8 {
            remainder = if remainder & 0x80 != 0 {
                (remainder << 1) ^ poly
            } else {
                remainder << 1
            };
        }
    }
    ((remainder >> 4) & 0x0f) as u8
}

/// gt_wt_03's per-byte xor of a rolling key.
fn chk_rollbyte(message: &[u8], gen: u16) -> u8 {
    let mut sum = 0u8;
    for &data in message {
        let mut key = gen;
        for i in (0..8).rev() {
            if (data >> i) & 1 != 0 {
                sum ^= (key & 0xff) as u8;
            }
            key >>= 1;
        }
    }
    sum
}

/// `bitbuffer_search`: the next pattern match at or after `from`.
fn find_pattern_from(row: &BitRow, pattern: &[u8], bits: usize, from: usize) -> Option<usize> {
    if bits == 0 || from + bits > row.bits {
        return None;
    }
    (from..=row.bits - bits).find(|&at| row.pattern_at(pattern, bits, at))
}

// ---------------------------------------------------------------------------
// burnhardbbq.c — Burnhard BBQ thermometer
// ---------------------------------------------------------------------------
pub fn burnhardbbq(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        // A row typically has 81 bits, but the last is just a coding artefact.
        if !(80..=81).contains(&row.bits) {
            continue;
        }
        let mut inverted = row.clone();
        inverted.invert();
        let b = row_bytes(&inverted, 10);

        // Reduce false positives.
        if b[0] == 0 && b[9] == 0 {
            continue;
        }
        // Sanity check (digest last byte).
        if lfsr_digest8_reflect(&b[..9], 0x31, 0xf4) != b[9] {
            continue;
        }

        let id = b[0];
        let channel = b[1] & 0x07;
        let temp_alarm = (b[1] & 0x80) != 0;
        let timer_alarm = (b[1] & 0x40) != 0;
        let timer_active = (b[1] & 0x10) != 0;
        let setpoint_raw = (i32::from(b[7] & 0x0f) << 8) | i32::from(b[6]);
        let temp_raw = (i32::from(b[7] & 0xf0) << 4) | i32::from(b[8]);
        let setpoint_c = f64::from(setpoint_raw - 500) * 0.1;
        let temp_c = f64::from(temp_raw - 500) * 0.1;

        let timer = format!("{:02x}:{:02x}", b[3], b[4] & 0x7f);

        let meat = match b[5] >> 4 {
            0 => "free",
            1 => "beef",
            2 => "veal",
            3 => "pork",
            4 => "chicken",
            5 => "lamb",
            6 => "fish",
            7 => "ham",
            _ => "",
        };
        let taste = match b[5] & 0x0f {
            0 => "rare",
            1 => "medium rare",
            2 => "medium",
            3 => "medium well",
            4 => "well done",
            _ => "",
        };

        let mut decoded = make("BurnhardBBQ")
            .device(id.to_string())
            .extra("channel", channel.to_string());
        if temp_raw != 0 {
            decoded = decoded.reading(IsmQuantity::TempC, temp_c);
        }
        decoded = decoded
            .extra("setpoint_C", format!("{setpoint_c:.0} C"))
            .extra("temperature_alarm", u8::from(temp_alarm).to_string())
            .extra("timer", timer)
            .extra("timer_active", u8::from(timer_active).to_string())
            .extra("timer_alarm", u8::from(timer_alarm).to_string());
        if !meat.is_empty() {
            decoded = decoded.extra("meat", meat);
        }
        if !taste.is_empty() {
            decoded = decoded.extra("taste", taste);
        }
        return vec![decoded.raw(&b)];
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// calibeur.c — Calibeur RF-104 temperature/humidity sensor
// ---------------------------------------------------------------------------
pub fn calibeur(bb: &BitBuffer) -> Vec<Decoded> {
    // Row [0] is empty due to the sync bit.
    let (Some(row), Some(row2)) = (bb.rows.get(1), bb.rows.get(2)) else {
        return Vec::new();
    };
    let b = row_bytes(row, 3);
    if (b[0] == 0 && b[1] == 0 && b[2] == 0) || (b[0] == 0xff && b[1] == 0xff && b[2] == 0xff) {
        return Vec::new();
    }

    let mut row = row.clone();
    row.invert();
    let mut row2 = row2.clone();
    row2.invert();

    if row.bits != 21 {
        return Vec::new();
    }
    let b = row_bytes(&row, 3);
    let b2 = row_bytes(&row2, 3);
    // Odd parity over the three bytes.
    if crc8(0x80, 0x00, &b) == 0 {
        return Vec::new();
    }
    // We want at least two identical messages in a row.
    if b != b2 {
        return Vec::new();
    }

    let bits = (u32::from(b[0] & 0x80) >> 7)
        | (u32::from(b[0] & 0x40) >> 5)
        | (u32::from(b[0] & 0x20) >> 3)
        | (u32::from(b[0] & 0x10) >> 1)
        | (u32::from(b[0] & 0x08) << 1)
        | (u32::from(b[0] & 0x04) << 3);
    let id = bits / 10;
    let mut temperature = (bits % 10) as f64 * 0.1;

    let bits = (u32::from(b[0] & 0x02) << 3)
        | (u32::from(b[0] & 0x01) << 5)
        | (u32::from(b[1] & 0x80) >> 7)
        | (u32::from(b[1] & 0x40) >> 5)
        | (u32::from(b[1] & 0x20) >> 3)
        | (u32::from(b[1] & 0x10) >> 1)
        | (u32::from(b[1] & 0x08) << 3);
    temperature += bits as f64 - 41.0;

    let bits = (u32::from(b[1] & 0x02) << 4)
        | (u32::from(b[1] & 0x01) << 6)
        | (u32::from(b[2] & 0x80) >> 7)
        | (u32::from(b[2] & 0x40) >> 5)
        | (u32::from(b[2] & 0x20) >> 3)
        | (u32::from(b[2] & 0x10) >> 1)
        | (u32::from(b[2] & 0x08) << 1);
    let humidity = bits;

    vec![make("Calibeur-RF104")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temperature)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// cardin.c — Cardin S466-TX2 garage door remote
// ---------------------------------------------------------------------------
pub fn cardin(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 24 {
        return Vec::new();
    }
    let b = row_bytes(row, 3);

    // Constrain the button to the four sane codes.
    let button_bits = b[2] & 0x3f;
    if !matches!(button_bits, 0x03 | 0x06 | 0x09 | 0x0c) {
        return Vec::new();
    }
    // Disallow the fourth tri-state option on the 9 DIP switches.
    let invalid = ((b[0] & 8) == 0 && (b[1] & 8) != 0)
        || ((b[0] & 16) == 0 && (b[1] & 16) != 0)
        || ((b[0] & 32) == 0 && (b[1] & 32) != 0)
        || ((b[0] & 64) == 0 && (b[1] & 64) != 0)
        || ((b[0] & 128) == 0 && (b[1] & 128) != 0)
        || ((b[2] & 128) == 0 && (b[2] & 64) != 0)
        || ((b[0] & 1) == 0 && (b[1] & 1) != 0)
        || ((b[0] & 2) == 0 && (b[1] & 2) != 0)
        || ((b[0] & 4) == 0 && (b[1] & 4) != 0);
    if invalid {
        return Vec::new();
    }

    // Get button code.
    const RBUTTON: [&str; 4] = ["11R", "10R", "01R", "00L?"];
    let idx = usize::from((b[2] & 0x0f) / 3);
    if idx == 0 || idx > RBUTTON.len() {
        return Vec::new();
    }
    let button = RBUTTON[idx - 1];

    // Get DIP tri-state switches.
    let pairs = [
        (b[0] & 8 != 0, b[1] & 8 != 0),
        (b[0] & 16 != 0, b[1] & 16 != 0),
        (b[0] & 32 != 0, b[1] & 32 != 0),
        (b[0] & 64 != 0, b[1] & 64 != 0),
        (b[0] & 128 != 0, b[1] & 128 != 0),
        (b[2] & 128 != 0, b[2] & 64 != 0),
        (b[0] & 1 != 0, b[1] & 1 != 0),
        (b[0] & 2 != 0, b[1] & 2 != 0),
        (b[0] & 4 != 0, b[1] & 4 != 0),
    ];
    let mut dip = ['-'; 9];
    for (i, (closed, bridged)) in pairs.iter().enumerate() {
        if *closed {
            dip[i] = if *bridged { '+' } else { 'o' };
        }
    }
    let dip: String = dip.iter().collect();

    vec![make("Cardin-S466")
        .extra("dipswitch", dip)
        .extra("rbutton", button)
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// cotech_36_7900.c — Cotech 36-7900 rain gauge
// ---------------------------------------------------------------------------
pub fn cotech_36_7900(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 8, 60) else {
        return Vec::new();
    };
    if row.bits != 60 {
        return Vec::new();
    }
    let b = row_bytes(row, 8);

    if b[0] != 0xab || (b[1] >> 4) != 0x8 {
        return Vec::new();
    }
    // Reserved 24-bit span; treated as a plausibility check.
    if b[3] != 0x00 || b[4] != 0x00 || b[5] != 0x00 {
        return Vec::new();
    }

    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let mut temp_raw = i32::from(((u16::from(b[1] & 0x0f)) << 8) | u16::from(b[2]));
    if temp_raw & 0x800 != 0 {
        temp_raw -= 0x1000;
    }
    let temperature_c = f64::from(temp_raw) * 0.1;
    let rain_raw = (u16::from(b[6]) << 4) | u16::from(b[7] >> 4);

    vec![make("Cotech-367900")
        .device(format!("{id:04x}"))
        .reading(IsmQuantity::TempC, temperature_c)
        .extra("rain_raw", rain_raw.to_string())
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// digitech_xc0324.c — Digitech XC-0324 / AmbientWeather FT005TH
// ---------------------------------------------------------------------------
pub fn digitech_xc0324(bb: &BitBuffer) -> Vec<Decoded> {
    const MESSAGE_BITLEN: usize = 48;
    const PREAMBLE: [u8; 1] = [0x5F];

    let mut events = 0usize;
    let mut data: Option<Decoded> = None;

    for row in &bb.rows {
        if row.bits < MESSAGE_BITLEN {
            continue;
        }
        let mut bitpos = 0usize;
        loop {
            let Some(pos) = find_pattern_from(row, &PREAMBLE, 8, bitpos) else {
                break;
            };
            if pos + MESSAGE_BITLEN > row.bits {
                break;
            }
            let b = get_bytes(row, pos, 6);
            if xor_bytes(&b) != 0x00 {
                bitpos = pos + MESSAGE_BITLEN;
                continue;
            }

            events += 1;
            if data.is_none() {
                let id = format!("{:02X}", b[1]);
                let temp = (u16::from(reverse8(b[3]) & 0x0f) << 8) | u16::from(reverse8(b[2]));
                let temperature = (i32::from(temp) - 400) as f64 * 0.1;
                let humidity = reverse8(b[4]);
                data = Some(
                    make("Digitech-XC0324")
                        .device(id)
                        .reading(IsmQuantity::TempC, temperature)
                        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                        .extra("mic", "CHECKSUM")
                        .raw(&b),
                );
            }
            bitpos = pos + MESSAGE_BITLEN;
        }
    }

    match data {
        Some(decoded) if events > 0 => {
            vec![decoded.extra("message_num", events.to_string())]
        }
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// esperanza_ews.c — Esperanza EWS
// ---------------------------------------------------------------------------
pub fn esperanza_ews(bb: &BitBuffer) -> Vec<Decoded> {
    // Require two leading sync pulses.
    if bb.rows.len() != 14 {
        return Vec::new();
    }
    if bb.rows[0].bits != 0 || bb.rows[1].bits != 0 {
        return Vec::new();
    }
    for row in (2..bb.rows.len() - 3).step_by(2) {
        let a = &bb.rows[row];
        let c = &bb.rows[row + 2];
        if a.bits != 42 || c.bits != 42 || a.bytes != c.bytes {
            return Vec::new();
        }
    }

    // Remove the two leading 0-bits and align the data.
    let b = get_bytes(&bb.rows[2], 2, 5);

    // CRC-4 poly 0x3, init 0x0 over 32 bits then XOR the next 4 bits.
    let crc = crc4(&b[..4], 0x3, 0x0) ^ (b[4] >> 4);
    if crc != (b[4] & 0xf) {
        return Vec::new();
    }

    let device_id = b[0];
    let channel = ((b[1] & 0x30) >> 4) + 1;
    // Battery status is the 7th bit 0x40. 0 = normal, 1 = low.
    let battery_low = (b[4] & 0x40) == 0x40;
    let temp_raw = (i32::from(b[2] & 0x0f) << 8) | i32::from(b[2] & 0xf0) | i32::from(b[1] & 0x0f);
    let temp_f = (f64::from(temp_raw) - 900.0) * 0.1;
    let humidity = ((b[3] & 0x0f) << 4) | ((b[3] & 0xf0) >> 4);

    vec![make("Esperanza-EWS")
        .device(device_id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery", if battery_low { "low" } else { "ok" })
        .reading(IsmQuantity::TempC, (temp_f - 32.0) / 1.8)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// esun_en2053.c — Esun EN2053 two-channel BBQ thermometer
// ---------------------------------------------------------------------------
pub fn esun_en2053(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 40) else {
        return Vec::new();
    };
    if row.bits != 40 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);

    if b[0] != 0xc0 {
        return Vec::new();
    }

    // Four even-parity flags plus the modulo-8 sum of b[0]..b[3].
    let mut chk = (u32::from(b[0]) + u32::from(b[1]) + u32::from(b[2]) + u32::from(b[3])) & 0x07;
    for (i, &byte) in b[..4].iter().enumerate() {
        chk |= u32::from(1 ^ parity8(byte)) << (4 + i);
    }
    if chk != u32::from(b[4]) {
        return Vec::new();
    }

    let temp1_raw = (u16::from(b[1]) << 4) | u16::from(b[2] >> 4);
    let temp2_raw = (u16::from(b[2] & 0x0f) << 8) | u16::from(b[3]);
    let probe1_ok = temp1_raw != 0xfd6; // disconnected probe marker
    let probe2_ok = temp2_raw != 0xfd6;

    let mut decoded = make("Esun-EN2053");
    if probe1_ok {
        decoded = decoded.reading(IsmQuantity::TempC, (f64::from(temp1_raw) - 32.0) / 1.8);
    }
    if probe2_ok {
        decoded = decoded.reading(IsmQuantity::TempC, (f64::from(temp2_raw) - 32.0) / 1.8);
    }
    vec![decoded.extra("mic", "CHECKSUM").raw(&b)]
}

// ---------------------------------------------------------------------------
// florabest.c — Florabest FB-TH-1 BBQ thermometer
// ---------------------------------------------------------------------------
pub fn florabest(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 30) else {
        return Vec::new();
    };
    if row.bits != 30 {
        return Vec::new();
    }
    let b = row_bytes(row, 4);

    if b[0] != 0x49 {
        return Vec::new();
    }
    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }

    // Parity check: XOR of all 30 bits (incl. the parity bit) is always 1.
    let mut parity = 0u8;
    for i in 0..30 {
        parity ^= row.get_bit(i);
    }
    if parity != 1 {
        return Vec::new();
    }

    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let temp_raw = (u16::from(b[2]) << 5) | u16::from(b[3] >> 3);
    let temp_f = f64::from(temp_raw) * 0.1 - 90.0;

    vec![make("Florabest-FBTH1")
        .device(format!("{id:04x}"))
        .reading(IsmQuantity::TempC, (temp_f - 32.0) / 1.8)
        .extra("mic", "PARITY")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// gasmate_ba1008.c — Gasmate BA1008 meat thermometer
// ---------------------------------------------------------------------------
pub fn gasmate_ba1008(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    // We expect 32 bits.
    if row.bits != 32 {
        return Vec::new();
    }
    let b = row_bytes(row, 4);

    // Preamble/model/type and first flag bit check.
    if (b[0] & 0xf8) != 0xf0 {
        return Vec::new();
    }
    // Nibble-wide add with carry.
    if (add_nibbles(&b) & 0x0f) != 0x0c {
        return Vec::new();
    }

    let sign = (b[0] & 0x04) >> 2;
    let huns = b[0] & 0x03;
    let tens = (b[1] & 0xf0) >> 4;
    let ones = b[1] & 0x0f;
    let temp_raw = i32::from(huns) * 100 + i32::from(tens) * 10 + i32::from(ones);
    let temp_c = if sign != 0 { -temp_raw } else { temp_raw };
    let unknown1 = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);

    vec![make("Gasmate-BA1008")
        .reading(IsmQuantity::TempC, f64::from(temp_c))
        .extra("unknown_1", format!("{unknown1:03x}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// gt_tmbbq05.c — Globaltronics Quigg GT-TMBBQ-05
// ---------------------------------------------------------------------------
pub fn gt_tmbbq05(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 5, 33) else {
        return Vec::new();
    };
    if row.bits != 33 {
        return Vec::new();
    }
    // Remove the leading bit and extract the 4 data bytes.
    let b = get_bytes(row, 1, 4);

    // Prevent false positives from 'allzero'.
    if b.iter().all(|v| *v == 0) {
        return Vec::new();
    }

    // Parity check over 7 nibbles (must be ODD).
    let mut p = b.clone();
    p[3] &= 0xf0;
    if parity_bytes(&p) != 0 {
        return Vec::new();
    }

    let sum = add_nibbles(&b[..3]) + u32::from(b[3] >> 4);
    if (sum & 0x0f) != u32::from(b[3] & 0x0f) {
        return Vec::new();
    }

    // Temperature: concat the upper bits and subtract the fixed offset 90.
    let tempf = (i32::from(b[3] & 0xc0) << 2 | i32::from(b[1])) - 90;
    let device_id = (u16::from(b[0]) << 8) | u16::from(b[2]);

    vec![make("GT-TMBBQ05")
        .device(device_id.to_string())
        .reading(IsmQuantity::TempC, (f64::from(tempf) - 32.0) / 1.8)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// gt_wt_02.c — Globaltronics GT-WT-02
// ---------------------------------------------------------------------------
pub fn gt_wt_02(bb: &BitBuffer) -> Vec<Decoded> {
    // A transmission contains at least a payload row and a framing row.
    if bb.rows.len() < 2 {
        return Vec::new();
    }

    for row in &bb.rows {
        let b = if row.bits == 39 {
            get_bytes(row, 2, 5)
        } else if row.bits == 37 {
            row_bytes(row, 5)
        } else {
            continue;
        };

        // Exclude all zeros.
        if b.iter().all(|v| *v == 0) {
            continue;
        }

        // Sum 8 nibbles, using 31 bits (the last bit is the checksum's MSB).
        let sum_nibbles = u32::from(b[0] >> 4)
            + u32::from(b[0] & 0xf)
            + u32::from(b[1] >> 4)
            + u32::from(b[1] & 0xf)
            + u32::from(b[2] >> 4)
            + u32::from(b[2] & 0xf)
            + u32::from(b[3] >> 4)
            + u32::from(b[3] & 0xe);
        // Last 6 bits as a number.
        let checksum = u32::from((b[3] & 1) << 5) + u32::from(b[4] >> 3);
        if (sum_nibbles & 0x3f) != checksum {
            continue;
        }

        let sensor_id = b[0];
        let battery_low = (b[1] >> 7) & 1 != 0;
        let button_pressed = (b[1] >> 6) & 1 != 0;
        let channel = (b[1] >> 4) & 3;
        let temp_raw = (((u16::from(b[1] & 0x0f)) << 12) | (u16::from(b[2]) << 4)) as i16;
        let temp_c = f64::from(temp_raw >> 4) * 0.1;

        if channel > 2 {
            continue;
        }
        // The sensor's specified temperature range is -20 C to 60 C.
        if !(-20.0..=60.0).contains(&temp_c) {
            continue;
        }

        // Values outside the measurable range use exact LL/HH sentinels.
        let humidity_raw = i32::from(b[3] >> 1);
        if humidity_raw != 10 && humidity_raw != 110 && !(20..=90).contains(&humidity_raw) {
            continue;
        }
        let humidity = match humidity_raw {
            10 => 0,
            110 => 100,
            _ => humidity_raw,
        };

        return vec![make("GT-WT02")
            .device(sensor_id.to_string())
            .extra("channel", (channel + 1).to_string())
            .extra("battery", if battery_low { "low" } else { "ok" })
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .extra("button", u8::from(button_pressed).to_string())
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// gt_wt_03.c — Globaltronics GT-WT-03
// ---------------------------------------------------------------------------
pub fn gt_wt_03(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.is_empty() {
        return Vec::new();
    }

    // Nominal 1 row or 23 rows, require more than half to match.
    let row = if bb.rows.len() > 1 {
        let Some(row) = repeated_row(bb, bb.rows.len() / 2 + 1, 41) else {
            return Vec::new();
        };
        row
    } else {
        &bb.rows[0]
    };

    if row.bits != 41 {
        return Vec::new();
    }

    let mut inverted = row.clone();
    inverted.invert();
    let b = row_bytes(&inverted, 5);

    // Exclude all zeros.
    if b.iter().all(|v| *v == 0) {
        return Vec::new();
    }

    // Accept only the correct checksum.
    let chk = chk_rollbyte(&b[..4], 0x3100) ^ b[4] ^ 0x2d;
    if chk != 0 {
        return Vec::new();
    }

    let sensor_id = b[0];
    let battery_low = (b[2] >> 7) & 1 != 0;
    let button_pressed = (b[2] >> 6) & 1 != 0;
    let channel = (b[2] >> 4) & 3;
    let temp_raw = (((u16::from(b[2] & 0x0f)) << 12) | (u16::from(b[3]) << 4)) as i16;
    let temp_c = f64::from(temp_raw >> 4) * 0.1;

    // -50.0 C to 70.0 C, plus the -50.1 C (Lo) and 70.1 C (Hi) indicators.
    if temp_c <= -50.2 || temp_c >= 70.2 {
        return Vec::new();
    }

    // Values outside the measurable range use exact LL/HH sentinels.
    let humidity_raw = i32::from(b[1]);
    if humidity_raw != 10 && humidity_raw != 110 && !(20..=95).contains(&humidity_raw) {
        return Vec::new();
    }
    let humidity = match humidity_raw {
        10 => 0,
        110 => 100,
        _ => humidity_raw,
    };

    vec![make("GT-WT03")
        .device(sensor_id.to_string())
        .extra("channel", (channel + 1).to_string())
        .extra("battery", if battery_low { "low" } else { "ok" })
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("button", u8::from(button_pressed).to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 121.0,
                sync_us: 840.0,
                ..OokSpec::pwm(240.0, 484.0, 0.0, 848.0)
            },
            burnhardbbq,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 560.0,
                sync_us: 1560.0,
                ..OokSpec::pwm(760.0, 2240.0, 0.0, 3200.0)
            },
            calibeur,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 350.0,
                sync_us: 6150.0,
                ..OokSpec::pwm(730.0, 1400.0, 1600.0, 32000.0)
            },
            cardin,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(1000.0, 2000.0, 3500.0, 4500.0)
            },
            cotech_36_7900,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(520.0, 1000.0, 0.0, 3000.0)
            },
            digitech_xc0324,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 4400.0, 9400.0)
            },
            esperanza_ews,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 500.0,
                ..OokSpec::ppm(1024.0, 2000.0, 3000.0, 7500.0)
            },
            esun_en2053,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 6000.0, 11000.0)
            },
            florabest,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 417.0,
                ..OokSpec::ppm(536.0, 1668.0, 0.0, 2000.0)
            },
            gasmate_ba1008,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 4200.0, 9100.0)
            },
            gt_tmbbq05,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1250.0,
                ..OokSpec::ppm(2500.0, 5000.0, 8000.0, 12000.0)
            },
            gt_wt_02,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 156.25,
                sync_us: 855.0,
                ..OokSpec::pwm(256.0, 625.0, 1000.0, 61000.0)
            },
            gt_wt_03,
        ),
    ]
}
