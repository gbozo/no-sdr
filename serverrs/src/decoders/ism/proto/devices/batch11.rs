//! Batch 11 of the native rtl_433 device port.
//!
//! These are the `emos_e6016` … `newkaku` decoders from the upstream device
//! list. Each function follows the corresponding `src/devices/*.c` callback
//! closely; the section comments name the upstream file. Disabled upstream
//! devices are ported too, since the registry does not model the `.disabled`
//! flag.
//!
//! Every device in this batch uses OOK pulse-width/position slicing, except for
//! the FSK variant of the Honeywell ActivLink doorbell (`FSK_PULSE_PWM`), which
//! is registered as an `fsk_pulse` entry next to its OOK entry.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, BitRow, OokSpec};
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

/// `bitbuffer_search` from an arbitrary offset: the first position at or after
/// `from` where `pattern` matches, or `None` when it is not found.
fn find_pattern_from(row: &BitRow, pattern: &[u8], bits: usize, from: usize) -> Option<usize> {
    if bits == 0 || row.bits < bits || from > row.bits - bits {
        return None;
    }
    (from..=row.bits - bits).find(|&at| row.pattern_at(pattern, bits, at))
}

/// The `ipos` that `bitbuffer_manchester_decode` returns: the input position
/// after the decoded pairs, stopping at the first pair of equal chips.
///
/// [`manchester_decode`] keeps going across a violation so that bit positions
/// survive for the decoders that check a checksum; this helper reproduces the
/// separate "how much was a valid Manchester stream" result that `nexa` and
/// `newkaku` gate on.
fn manchester_pos(row: &BitRow, start: usize, max_bits: usize) -> usize {
    let mut len = row.bits;
    if max_bits != 0 && len > start + max_bits * 2 {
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
    }
    ipos
}

// ---------------------------------------------------------------------------
// emos_e6016.c — EMOS E6016 weather station, EMOS E6018 sensor
// ---------------------------------------------------------------------------
pub fn emos_e6016(bb: &BitBuffer) -> Vec<Decoded> {
    // `bitbuffer_find_repeated_prefix(bitbuffer, 3, 120 - 8)`: the repeat
    // counter byte at the end is ignored.
    let Some(row) = repeated_prefix(bb, 3, 112) else {
        return Vec::new();
    };
    if row.bits != 120 {
        return Vec::new();
    }

    // Model check 55 5a 7c, on the un-inverted frame.
    let head = row_bytes(row, 3);
    if head[0] != 0x55 || head[1] != 0x5a || head[2] != 0x7c {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();
    let b = row_bytes(&inv, 15);

    if (add_bytes(&b[..13]) as u8) != b[13] {
        return Vec::new();
    }

    let id = b[3];
    let variant = (b[4] >> 6) & 0x3; // 0: E6018 (no wind, fake clock), 2: E6016
    let is_e6018 = variant != 2;
    let battery = (b[12] >> 2) & 0x1;
    let dcf77 = (u32::from(b[4] & 0x3f) << 26)
        | (u32::from(b[5]) << 18)
        | (u32::from(b[6]) << 10)
        | (u32::from(b[7]) << 2)
        | u32::from(b[8] >> 6);
    let dcf77_sec = dcf77 & 0x3f;
    let dcf77_min = (dcf77 >> 6) & 0x3f;
    let dcf77_hour = (dcf77 >> 12) & 0x1f;
    let dcf77_day = (dcf77 >> 17) & 0x1f;
    let dcf77_mth = (dcf77 >> 22) & 0x0f;
    let dcf77_year = (dcf77 >> 26) & 0x3f;
    let channel = ((b[8] >> 4) & 0x3) + 1;
    let temp_raw = ((u16::from(b[8] & 0x0f) << 12) | (u16::from(b[9]) << 4)) as i16;
    let temp_c = f64::from(temp_raw >> 4) * 0.1;
    let humidity = b[10];
    let speed_ms = f64::from(b[11]) * 0.295;
    let dir_raw = b[12] >> 4;
    let dir_deg = f64::from(dir_raw) * 22.5;
    let clock = format!(
        "{:4}-{:02}-{:02}T{:02}:{:02}:{:02}",
        dcf77_year + 2000,
        dcf77_mth,
        dcf77_day,
        dcf77_hour,
        dcf77_min,
        dcf77_sec
    );

    let model = if is_e6018 {
        "EMOS-E6018"
    } else {
        "EMOS-E6016"
    };
    let mut d = make(model)
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", battery.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity));
    if !is_e6018 {
        d = d
            .reading(IsmQuantity::WindAvgMs, speed_ms)
            .reading(IsmQuantity::WindDirDeg, dir_deg)
            .extra("radio_clock", clock);
    }

    vec![d.extra("mic", "CHECKSUM").raw(&b)]
}

// ---------------------------------------------------------------------------
// emos_e6016_rain.c — EMOS E6016 rain gauge
// ---------------------------------------------------------------------------
pub fn emos_e6016_rain(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 72) else {
        return Vec::new();
    };
    if !(72..=73).contains(&row.bits) {
        return Vec::new();
    }

    // Model check 55 5a 75, on the un-inverted frame.
    let head = row_bytes(row, 3);
    if head[0] != 0x55 || head[1] != 0x5a || head[2] != 0x75 {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();
    let b = row_bytes(&inv, 9);

    if (add_bytes(&b[..8]) as u8) != b[8] {
        return Vec::new();
    }

    let id = b[3];
    let battery = b[4] >> 6;
    let rain_raw = (u16::from(b[6] & 0x0f) << 8) | u16::from(b[7]);
    let rain_mm = f64::from(rain_raw) * 0.7;

    vec![make("EMOS-E6016R")
        .device(id.to_string())
        .extra("battery_ok", bool_int(battery != 0))
        .reading(IsmQuantity::RainMm, rain_mm)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// honeywell.c — Honeywell (Ademco) Door/Window Sensors, 2Gig DW10/DW11
// ---------------------------------------------------------------------------
pub fn honeywell(bb: &BitBuffer) -> Vec<Decoded> {
    // Full preamble is 0xFFFE decoded, i.e. 0x555556 raw Manchester.
    const PREAMBLE: [u8; 3] = [0x55, 0x55, 0x56];

    // We expect a single row only; this reduces collisions.
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if bb.rows.len() != 1 || row.bits < 120 {
        return Vec::new();
    }

    let raw_len = row.bits;
    let mut b = [0u8; 10];
    let mut found = false;
    let mut raw_pos = 0usize;

    while let Some(pos) = find_pattern_from(row, &PREAMBLE, 24, raw_pos) {
        if pos + 24 >= raw_len {
            break;
        }
        let decoded = manchester_decode(row, pos + 24, 96);
        raw_pos = pos + 1; // try the next possible (possibly off-by-one) match too

        let len = decoded.bits;
        if len < 48 {
            continue;
        }
        let db = row_bytes(&decoded, 10);
        b.copy_from_slice(&db);

        let channel = b[0] >> 4;
        let device_id =
            (u32::from(b[0] & 0xf) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let crc = (u16::from(b[4]) << 8) | u16::from(b[5]);

        if device_id == 0 && crc == 0 {
            continue; // reduce collisions
        }

        let crc_calculated = if matches!(channel, 0x2 | 0x4 | 0x9 | 0xA | 0xC) {
            // 2GIG brand, also Type 0xC for tilt sensors.
            crc16(0x8050, 0, &b[..4])
        } else {
            // channel == 0x8
            crc16(0x8005, 0, &b[..4])
        };
        if crc == crc_calculated {
            found = true;
            break;
        }
    }
    if !found {
        return Vec::new();
    }

    let event = b[3];
    // Decoded event bits: CTRABHUU (the exact meaning varies by device type).
    let contact = (event & 0x80) >> 7;
    let tamper = (event & 0x40) >> 6;
    let reed = (event & 0x20) >> 5;
    let alarm = (event & 0x10) >> 4;
    let battery_low = (event & 0x08) >> 3;
    let heartbeat = (event & 0x04) >> 2;
    let channel = b[0] >> 4;
    let device_id = (u32::from(b[0] & 0xf) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);

    vec![make("Honeywell-Security")
        .device(format!("{device_id:05x}"))
        .extra("channel", channel.to_string())
        .extra("event", format!("{event:02x}"))
        .extra("state", if contact != 0 { "open" } else { "closed" })
        .extra("contact_open", contact.to_string())
        .extra("reed_open", reed.to_string())
        .extra("alarm", alarm.to_string())
        .extra("tamper", tamper.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .extra("heartbeat", heartbeat.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// honeywell_wdb.c — Honeywell ActivLink doorbell / PIR / contact
// ---------------------------------------------------------------------------
pub fn honeywell_wdb(bb: &BitBuffer) -> Vec<Decoded> {
    // The device transmits many rows; check for 4 matching rows.
    let Some(row) = repeated_row(bb, 4, 48) else {
        return Vec::new();
    };
    if row.bits != 48 {
        return Vec::new();
    }

    let mut inv = row.clone();
    inv.invert();
    let bytes = row_bytes(&inv, 6);

    // No need to extract values for this simple sanity test.
    if (bytes[0] == 0 && bytes[2] == 0 && bytes[4] == 0 && bytes[5] == 0)
        || (bytes[0] == 0xff && bytes[2] == 0xff && bytes[4] == 0xff && bytes[5] == 0xff)
    {
        return Vec::new();
    }

    // The parity over the 48 bits (including the parity bit) must be even.
    if parity_bytes(&bytes) != 0 {
        return Vec::new();
    }

    let device =
        (u32::from(bytes[0]) << 12) | (u32::from(bytes[1]) << 4) | u32::from(bytes[2] >> 4);
    let typ = (bytes[3] & 0x70) >> 4;
    let class = match typ {
        0x1 => "PIR-Motion",
        0x2 => "Doorbell",
        0x5 => "Contact",
        _ => "Unknown",
    };
    let alert = match bytes[4] & 0x3 {
        0x0 => "Normal",
        0x1 | 0x2 => "High",
        0x3 => "Full",
        _ => "Unknown",
    };

    // This bit has two uses depending on whether the sensor is a bell push or
    // a contact sensor.
    let knock_bit = (bytes[5] & 0x10) >> 4;
    let (secret_knock, tampered) = if typ == 0x5 {
        (0, knock_bit)
    } else {
        (knock_bit, 0)
    };

    let relay = (bytes[5] & 0x8) >> 3;
    let battery = (bytes[5] & 0x2) >> 1;
    let opened = (bytes[5] & 0x20) >> 5;
    let closed = (bytes[5] & 0x40) >> 6;
    let open: i32 = if opened != 0 && closed == 0 {
        1
    } else if opened == 0 && closed != 0 {
        0
    } else {
        -1
    };

    vec![make("Honeywell-ActivLink")
        .device(format!("{device:x}"))
        .extra("subtype", class)
        .extra("battery_ok", bool_int(battery == 0))
        .extra("alert", alert)
        .extra("secret_knock", secret_knock.to_string())
        .extra("open", open.to_string())
        .extra("tampered", tampered.to_string())
        .extra("relay", relay.to_string())
        .extra("mic", "PARITY")
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// ht680.c — HT680 based remote control
// ---------------------------------------------------------------------------
pub fn ht680(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        // Length of the packet is 41 (36 data bits + 5 sync bits).
        if row.bits != 41 {
            continue;
        }
        let head = row_bytes(row, 1);
        if (head[0] & 0xf8) != 0xa8 {
            continue;
        }

        // Remove the 5 sync bits; `bitbuffer_extract_bytes` masks the unused
        // low bits of the last byte.
        let mut b = get_bytes(row, 5, 5);
        b[4] &= 0xf0;

        if (b[1] & 0xf0) != 0xa0
            || (b[2] & 0x0c) != 0x08
            || (b[3] & 0x30) != 0x20
            || (b[4] & 0xf0) != 0xa0
        {
            continue;
        }

        // Tristate coding: two bits per symbol, four symbols per byte.
        let mut tristate = String::with_capacity(20);
        for &byte in &b {
            for bit in [7usize, 5, 3, 1] {
                tristate.push(match (byte >> (bit - 1)) & 0x03 {
                    0x00 => '0',
                    0x01 => 'X', // invalid code 01
                    0x02 => 'Z', // floating state Z is 10
                    0x03 => '1',
                    _ => '?',
                });
            }
        }
        tristate.truncate(18); // drop the last two unused bits

        let address =
            (u32::from(b[0]) << 12) | (u32::from(b[1]) << 4) | u32::from(b[2] >> 4);
        let button1 = b[3] & 0x03;
        let button2 = (b[3] >> 2) & 0x03;
        let button3 = (b[3] >> 6) & 0x03;
        let button4 = b[2] & 0x03;
        let pressed = |v: u8| if v == 3 { "PRESSED" } else { "" };

        return vec![make("HT680-Remote")
            .device(format!("0x{address:06X}"))
            .extra("button1", pressed(button1))
            .extra("button2", pressed(button2))
            .extra("button3", pressed(button3))
            .extra("button4", pressed(button4))
            .extra("tristate", tristate)
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// inovalley-kw9015b.c — Inovalley kw9015b / TFA Dostmann 30.3161
// ---------------------------------------------------------------------------
pub fn kw9015b(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 36) else {
        return Vec::new();
    };
    if row.bits > 36 {
        return Vec::new();
    }

    let b = row_bytes(row, 5);

    let r0 = reverse8(b[0]);
    let r1 = reverse8(b[1]);
    let r2 = reverse8(b[2]);
    let r3 = reverse8(b[3]);

    let device = r0 & 0x0f;
    let temp_raw = ((u16::from(r2) << 8) | u16::from(r1 & 0xf0)) as i16;
    let temp_c = f64::from(temp_raw >> 4) * 0.1;
    let rain = (u32::from(r0 & 0xc0) << 4)
        | (u32::from(r1 & 0x06) << 7)
        | u32::from(r3);
    let chksum = u32::from(r0 >> 4) + u32::from(r0 & 0x0f)
        + u32::from(r1 >> 4)
        + u32::from(r1 & 0x0f)
        + u32::from(r2 >> 4)
        + u32::from(r2 & 0x0f)
        + u32::from(r3 >> 4)
        + u32::from(r3 & 0x0f);
    let battery_low = b[1] >> 7;

    if (chksum & 0x0f) != u32::from(reverse8(b[4]) & 0x0f) {
        return Vec::new();
    }

    vec![make("Inovalley-kw9015b")
        .device(device.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .extra("rain", rain.to_string())
        .reading(IsmQuantity::RainMm, f64::from(rain) * 0.45)
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// interlogix.c — Interlogix/GE/UTC security devices
// ---------------------------------------------------------------------------
pub fn interlogix(bb: &BitBuffer) -> Vec<Decoded> {
    const MSG_BIT_LEN: usize = 46;
    // Only the bottom 8 bits of the 13-bit preamble (0000 0001) are searched.
    const PREAMBLE: [u8; 1] = [0x01];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if !(57..=64).contains(&row.bits) {
        return Vec::new();
    }

    let Some(bit_offset) = row.find_pattern(&PREAMBLE, 8) else {
        return Vec::new();
    };
    let bit_offset = bit_offset + 8;

    // `bitbuffer_extract_bytes` masks the unused bottom bits of the last byte.
    let mut message = get_bytes(row, bit_offset, (MSG_BIT_LEN + 7) / 8);
    message[5] &= 0xfc;

    // Reduce false positives: abort if the id or code looks wrong.
    if message[0] == 0x00 && message[1] == 0x00 && message[2] == 0x00 {
        return Vec::new();
    }
    if message[0] == 0xff && message[1] == 0xff && message[2] == 0xff {
        return Vec::new();
    }
    if message[3] == 0x00 && message[4] == 0x00 && message[5] == 0x00 {
        return Vec::new();
    }
    if message[3] == 0xff && message[4] == 0xff && message[5] == 0xff {
        return Vec::new();
    }

    // Parity check: even data bits from message[0..40] and odd data bits from
    // message[1..41], i.e. five bytes and two (top-most) bits.
    let mut parity = message[0] ^ message[1] ^ message[2] ^ message[3] ^ message[4];
    parity = (parity >> 4) ^ (parity & 0xF);
    parity = (parity >> 2) ^ (parity & 0x3);
    parity ^= message[5] >> 6;
    if parity ^ 0x3 != 0 {
        return Vec::new();
    }

    let type_code = reverse8(message[2]) >> 4;
    let device_type = match type_code {
        0xa => "contact",
        0xf => "keyfob",
        0x4 => "motion",
        0x6 => "heat",
        0x9 => "glass", // switch1 changes from open to closed on trigger
        0xd => "glass", // newer Shatterpro
        0xe => "freeze",
        0x2 => "smoke",
        0x3 => "panic",
        _ => return Vec::new(),
    };

    let device_serial = format!(
        "{:02x}{:02x}{:02x}",
        reverse8(message[2]),
        reverse8(message[1]),
        reverse8(message[0])
    );
    let raw_message = format!("{:02x}{:02x}{:02x}", message[3], message[4], message[5]);

    let (low_battery, f1, f2, f3, f4, f5) = if type_code == 0xf {
        // Keyfob logic, see the protocol addendum for the exceptions.
        (
            false,
            if (message[3] & 0xe) == 0x4 { "CLOSED" } else { "OPEN" },
            if (message[3] & 0xe) == 0x8 { "CLOSED" } else { "OPEN" },
            if (message[3] & 0xe) == 0xc { "CLOSED" } else { "OPEN" },
            if (message[3] & 0xe) == 0x2 { "CLOSED" } else { "OPEN" },
            if (message[3] & 0xe) == 0xa { "CLOSED" } else { "OPEN" },
        )
    } else {
        (
            (message[3] & 0x10) != 0,
            if message[3] & 0x04 != 0 { "OPEN" } else { "CLOSED" },
            if message[3] & 0x01 != 0 { "OPEN" } else { "CLOSED" },
            if message[4] & 0x40 != 0 { "OPEN" } else { "CLOSED" },
            if message[4] & 0x10 != 0 { "OPEN" } else { "CLOSED" },
            if message[4] & 0x04 != 0 { "OPEN" } else { "CLOSED" },
        )
    };

    vec![make("Interlogix-Security")
        .device(device_serial)
        .extra("subtype", device_type)
        .extra("battery_ok", bool_int(!low_battery))
        .extra("switch1", f1)
        .extra("switch2", f2)
        .extra("switch3", f3)
        .extra("switch4", f4)
        .extra("switch5", f5)
        .extra("raw_message", raw_message)
        .raw(&message)]
}

// ---------------------------------------------------------------------------
// lacrosse_tx141x.c — LaCrosse TX141-Bv2/Bv3, TX141TH-Bv2, TX141W, TX145wsdth
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tx141 {
    W,
    Th,
    Bv2,
    B,
    Bv3,
}

pub fn lacrosse_tx141x(bb: &BitBuffer) -> Vec<Decoded> {
    // The whole buffer is inverted before the repeated-row search.
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }
    let inv = BitBuffer { rows };

    // Find the most frequent data packet; require at least 5 out of 12 or 3 of
    // 4 repeats (allows a 4-repeat transmission to contain a bogus extra row).
    let min_repeats = if inv.rows.len() > 5 { 5 } else { 3 };
    let mut selected = repeated_row(&inv, min_repeats, 32);

    // Try again for TX141W/TX145wsdth, require at least 2 out of 3-7 repeats.
    if selected.is_none() {
        selected = repeated_row(&inv, 2, 64);
    }

    // TX141TH has its own CRC, so a single passing row is enough.
    if selected.is_none() && inv.rows.len() <= 4 {
        selected = inv.rows.iter().find(|row| {
            (row.bits == 40 || row.bits == 41) && {
                let b = row_bytes(row, 5);
                lfsr_digest8_reflect(&b[..4], 0x31, 0xf4) == b[4]
            }
        });
    }
    let Some(row) = selected else {
        return Vec::new();
    };

    let bits = row.bits;
    let device = if bits >= 64 {
        Tx141::W
    } else if bits > 41 {
        return Vec::new();
    } else if bits >= 41 {
        if inv.rows.len() > 12 {
            return Vec::new(); // false positive with GT-WT03
        }
        Tx141::Th // actually TX141TH-Bv3
    } else if bits >= 40 {
        Tx141::Th
    } else if bits >= 37 {
        Tx141::Bv2
    } else if bits == 32 {
        Tx141::B
    } else {
        Tx141::Bv3
    };

    let b = row_bytes(row, 9);

    if device == Tx141::W {
        if b[0] >> 3 != 0x01 {
            return Vec::new();
        }
        if crc8(0x31, 0x00, &b[..8]) != 0 {
            return Vec::new();
        }

        let id = (u32::from(b[0] & 0x07) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let battery_low = b[3] >> 7;
        let test = (b[3] & 0x40) >> 6;
        let channel = (b[3] & 0x30) >> 4;
        let typ = b[3] & 0x0f;
        let temp_raw = (u16::from(b[4]) << 4) | u16::from(b[5] >> 4);
        let humidity = (u16::from(b[5] & 0x0f) << 8) | u16::from(b[6]);

        let d = match typ {
            1 => {
                // Temp/hum.
                let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;
                make("LaCrosse-TX141W")
                    .device(format!("{id:05x}"))
                    .extra("channel", format!("{channel:01x}"))
                    .extra("battery_ok", bool_int(battery_low == 0))
                    .reading(IsmQuantity::TempC, temp_c)
                    .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                    .extra("test", test.to_string())
                    .extra("mic", "CRC")
                    .raw(&b)
            }
            2 => {
                // Wind: the direction is carried in the humidity field. The
                // upstream field is km/h; the report type is m/s.
                let speed_kmh = f64::from(temp_raw) * 0.1;
                make("LaCrosse-TX141W")
                    .device(format!("{id:05x}"))
                    .extra("channel", format!("{channel:01x}"))
                    .extra("battery_ok", bool_int(battery_low == 0))
                    .reading(IsmQuantity::WindAvgMs, speed_kmh / 3.6)
                    .reading(IsmQuantity::WindDirDeg, f64::from(humidity))
                    .extra("test", test.to_string())
                    .extra("mic", "CRC")
                    .raw(&b)
            }
            _ => return Vec::new(),
        };

        return vec![d];
    }

    let id = b[0];
    let battery_ok = if device == Tx141::Th {
        b[1] >> 7 == 0
    } else {
        b[1] >> 7 != 0
    };
    let test = (b[1] & 0x40) >> 6;
    let channel = (b[1] & 0x30) >> 4;
    let temp_raw = (u16::from(b[1] & 0x0F) << 8) | u16::from(b[2]);
    let temp_c = (f64::from(temp_raw) - 500.0) * 0.1; // temperature in C

    let humidity = if device == Tx141::Th { b[3] } else { 0 };

    if id == 0
        || (device == Tx141::Th && (humidity == 0 || humidity > 100))
        || temp_c < -40.0
        || temp_c > 140.0
    {
        return Vec::new();
    }

    let test_str = if test != 0 { "Yes" } else { "No" };
    let d = match device {
        Tx141::B => make("LaCrosse-TX141B")
            .device(format!("{id:02x}"))
            .reading(IsmQuantity::TempC, temp_c)
            .extra("battery_ok", bool_int(battery_ok))
            .extra("test", test_str)
            .raw(&b),
        Tx141::Bv2 => make("LaCrosse-TX141Bv2")
            .device(format!("{id:02x}"))
            .extra("channel", channel.to_string())
            .reading(IsmQuantity::TempC, temp_c)
            .extra("battery_ok", bool_int(battery_ok))
            .extra("test", test_str)
            .raw(&b),
        Tx141::Bv3 => make("LaCrosse-TX141Bv3")
            .device(format!("{id:02x}"))
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(battery_ok))
            .reading(IsmQuantity::TempC, temp_c)
            .extra("test", test_str)
            .raw(&b),
        Tx141::Th => {
            // Digest check for TX141TH-Bv2.
            if lfsr_digest8_reflect(&b[..4], 0x31, 0xf4) != b[4] {
                return Vec::new();
            }
            make("LaCrosse-TX141THBv2")
                .device(format!("{id:02x}"))
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_ok))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .extra("test", test_str)
                .extra("mic", "CRC")
                .raw(&b)
        }
        Tx141::W => unreachable!(),
    };

    vec![d]
}

// ---------------------------------------------------------------------------
// lightwave_rf.c — LightwaveRF
// ---------------------------------------------------------------------------
/// Decode a nibble from a byte value; `None` for an invalid byte.
fn lightwave_rf_nibble_from_byte(v: u8) -> Option<u8> {
    match v {
        0xF6 => Some(0x0),
        0xEE => Some(0x1),
        0xED => Some(0x2),
        0xEB => Some(0x3),
        0xDE => Some(0x4),
        0xDD => Some(0x5),
        0xDB => Some(0x6),
        0xBE => Some(0x7),
        0xBD => Some(0x8),
        0xBB => Some(0x9),
        0xB7 => Some(0xA),
        0x7E => Some(0xB),
        0x7D => Some(0xC),
        0x7B => Some(0xD),
        0x77 => Some(0xE),
        0x6F => Some(0xF),
        _ => None,
    }
}

pub fn lightwave_rf(bb: &BitBuffer) -> Vec<Decoded> {
    // Transmitted pulses are always 72; pulse 72 (the delimiting "1") is not
    // demodulated, as its gap becomes end-of-message, so 71 bits are expected.
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if bb.rows.len() != 1 || row.bits != 71 {
        return Vec::new();
    }

    // Polarity is inverted.
    let mut inv = row.clone();
    inv.invert();

    // Expand every "0" to "10" (bit stuffing).
    let mut expanded = BitRow::new();
    for n in 0..inv.bits {
        if inv.get_bit(n) != 0 {
            expanded.push_bit(1);
        } else {
            expanded.push_bit(1);
            expanded.push_bit(0);
        }
    }

    // Due to the encoding there are two "0"s per byte: 91 bits.
    if expanded.bits != 91 {
        return Vec::new();
    }

    // Strip the delimiter bits.
    let mut bit_idx = 0usize;
    if expanded.get_bit(bit_idx) == 0 {
        return Vec::new();
    }
    bit_idx += 1;

    let mut stripped = BitRow::new();
    for _ in 0..10 {
        // We have 10 bytes; the final delimiter bit will be missing.
        if expanded.get_bit(bit_idx) == 0 {
            return Vec::new();
        }
        bit_idx += 1;
        for _ in 0..8 {
            stripped.push_bit(expanded.get_bit(bit_idx));
            bit_idx += 1;
        }
    }

    // Decode the ten bytes to ten nibbles.
    let bytes = row_bytes(&stripped, 10);
    let mut nibbles = [0u8; 10];
    for (n, &byte) in bytes.iter().enumerate() {
        match lightwave_rf_nibble_from_byte(byte) {
            Some(nibble) => nibbles[n] = nibble,
            None => return Vec::new(),
        }
    }

    // The decoded nibbles form a 40-bit stream: parameter, subunit/command and
    // then the 24-bit id.
    let parameter = (nibbles[0] << 4) | nibbles[1];
    let subunit = nibbles[2];
    let command = nibbles[3];
    let id = (u32::from((nibbles[4] << 4) | nibbles[5]) << 16)
        | (u32::from((nibbles[6] << 4) | nibbles[7]) << 8)
        | u32::from((nibbles[8] << 4) | nibbles[9]);

    vec![make("Lightwave-RF")
        .device(format!("{id:06x}"))
        .extra("subunit", subunit.to_string())
        .extra("command", command.to_string())
        .extra("parameter", parameter.to_string())
        .raw(&bytes)]
}

// ---------------------------------------------------------------------------
// markisol.c — Markisol / E-Motion / BOFU / Rollerhouse curtain remote
// ---------------------------------------------------------------------------
pub fn markisol(bb: &BitBuffer) -> Vec<Decoded> {
    const CONTROL: [&str; 16] = [
        "Limit (0)", // seems like Limit=0 for channel=1, otherwise Limit=13
        "Down (1)",
        "? (2)",
        "H-Down (3)",
        "Confirm (4)",
        "Stop (5)",
        "? (6)",
        "? (7)",
        "? (8)",
        "? (9)",
        "? (10)",
        "? (11)",
        "Up (12)",
        "Limit (13)",
        "H-Up (14)",
        "? (15)",
    ];

    // The frame is erroneously interpreted as 41 bits, the last frame picks up
    // an extra bit at the end (42).
    let Some(row) = bb
        .rows
        .iter()
        .find(|row| row.bits == 41 || row.bits == 42)
    else {
        return Vec::new();
    };

    let b = row_bytes(row, 6);
    let mut buf = [0u8; 5];
    let mut cksum = 0u8;
    for j in 0..5 {
        // Shift the stream to discard the spurious first bit.
        let shifted = ((u16::from(b[j]) << 1) | u16::from(b[j + 1] >> 7)) as u8;
        buf[j] = !reverse8(shifted);
        cksum = cksum.wrapping_add(buf[j]);
    }

    if cksum != 1 {
        return Vec::new();
    }

    let address = (u16::from(buf[0]) << 8) | u16::from(buf[1]);
    let channel = buf[2] & 0xf;
    let control = ((buf[2] >> 4) & !0x02u8) | ((buf[3] & 0x10) >> 3);
    let zone = ((buf[2] & 0x20) >> 5) + ((buf[3] & 0x80) >> 6) + 1;

    vec![make("Markisol")
        .device(format!("{address:04X}"))
        .extra("control", CONTROL[usize::from(control) & 0xf])
        .extra("channel", channel.to_string())
        .extra("zone", zone.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&buf)]
}

// ---------------------------------------------------------------------------
// megacode.c — Linear Megacode garage/gate remote
// ---------------------------------------------------------------------------
pub fn megacode(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 1, 144) else {
        return Vec::new();
    };
    let l = row.bits;
    if !(136..=148).contains(&l) {
        return Vec::new();
    }

    let b = row_bytes(row, (l + 7) / 8);
    let mut raw = 0u32;
    let mut frame_counter = 0u32;

    for i in 0..l {
        if (u16::from(b[i / 8]) << (i % 8)) & 0x80 != 0 {
            if (i + 4) % 6 > 2 {
                raw |= 0x800000u32 >> ((i + 4) / 6);
            }
            frame_counter += 1;
        }
    }

    if frame_counter != 24 {
        return Vec::new();
    }

    let facility = (raw >> 19) & 0xf;
    let id = (raw >> 3) & 0xffff;
    let button = raw & 0x7;

    vec![make("Megacode-Remote")
        .device(id.to_string())
        .extra("raw", format!("{raw:06X}"))
        .extra("facility", facility.to_string())
        .extra("button", button.to_string())
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// nexa.c — Nexa (LMST-606 magnetic sensor)
// ---------------------------------------------------------------------------
pub fn nexa(bb: &BitBuffer) -> Vec<Decoded> {
    // `bitbuffer->syncs_before_row[0] != 1` is not modelled by the native
    // BitBuffer; the 64/72-bit row and the Manchester position check below are
    // what gate this frame.
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 64 && row.bits != 72 {
        return Vec::new();
    }

    let pos = manchester_pos(row, 0, 80);
    let mut databits = manchester_decode(row, 0, 80);
    databits.invert();

    // Reject codes when Manchester decoding fails.
    if pos != 64 && pos != 72 {
        return Vec::new();
    }

    let b = row_bytes(&databits, 4);
    let id = (u32::from(b[0]) << 18)
        | (u32::from(b[1]) << 10)
        | (u32::from(b[2]) << 2)
        | u32::from(b[3] >> 6); // ID, 26 bits
    let group_cmd = (b[3] >> 5) & 1;
    let on_bit = (b[3] >> 4) & 1;
    let channel = ((b[3] >> 2) & 0x03) ^ 0x03; // inverted
    let unit = (b[3] & 0x03) ^ 0x03; // inverted

    vec![make("Nexa-Security")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("state", if on_bit != 0 { "ON" } else { "OFF" })
        .extra("unit", unit.to_string())
        .extra("group", group_cmd.to_string())
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// newkaku.c — KlikAanKlikUit wireless switch
// ---------------------------------------------------------------------------
pub fn newkaku(bb: &BitBuffer) -> Vec<Decoded> {
    // The sync check (`syncs_before_row[0]`) is not modelled by the native
    // BitBuffer, as in `nexa` above.
    let Some(src) = bb.rows.first() else {
        return Vec::new();
    };
    if src.bits != 64 && src.bits != 72 {
        return Vec::new();
    }

    // 11 for command indicates DIM; four extra bits carry the DIM value. Clear
    // the second bit so the ternary stream decodes as ON.
    let dim_cmd = src
        .bytes
        .get(6)
        .is_some_and(|v| (*v & 0x03) == 0x03);
    let mut row = src.clone();
    if dim_cmd {
        row.bytes[6] &= 0xfe;
    }

    let pos = manchester_pos(&row, 0, 80);
    let mut databits = manchester_decode(&row, 0, 80);
    databits.invert();

    // Reject codes when Manchester decoding fails.
    if pos != 64 && pos != 72 {
        return Vec::new();
    }

    let b = row_bytes(&databits, 5);
    let id = (u32::from(b[0]) << 18)
        | (u32::from(b[1]) << 10)
        | (u32::from(b[2]) << 2)
        | u32::from(b[3] >> 6); // ID, 26 bits
    let group_cmd = (b[3] >> 5) & 1;
    let on_bit = (b[3] >> 4) & 1;
    let unit = b[3] & 0x0f;
    let dv = b[4] >> 4;

    vec![make("KlikAanKlikUit-Switch")
        .device(id.to_string())
        .extra("unit", unit.to_string())
        .extra("group_call", if group_cmd != 0 { "Yes" } else { "No" })
        .extra("command", if on_bit != 0 { "On" } else { "Off" })
        .extra("dim", if dim_cmd { "Yes" } else { "No" })
        .extra("dim_value", dv.to_string())
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // emos_e6016.c: OOK_PULSE_PWM, sync_width 1836
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 199.0,
                sync_us: 1836.0,
                ..OokSpec::pwm(280.0, 796.0, 3000.0, 850.0)
            },
            emos_e6016,
        ),
        // emos_e6016_rain.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                ..OokSpec::pwm(300.0, 800.0, 1000.0, 2500.0)
            },
            emos_e6016_rain,
        ),
        // honeywell.c: OOK_PULSE_PCM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 34.0,
                ..OokSpec::pcm(136.0, 0.0, 408.0)
            },
            honeywell,
        ),
        // honeywell_wdb.c: OOK_PULSE_PWM, sync_width 500
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 85.0,
                sync_us: 500.0,
                ..OokSpec::pwm(175.0, 340.0, 0.0, 5000.0)
            },
            honeywell_wdb,
        ),
        // honeywell_wdb.c: FSK_PULSE_PWM variant of the same callback
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 80.0,
                sync_us: 500.0,
                ..OokSpec::pwm(160.0, 320.0, 0.0, 560.0)
            },
            honeywell_wdb,
        ),
        // ht680.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 150.0,
                ..OokSpec::pwm(200.0, 600.0, 1200.0, 14000.0)
            },
            ht680,
        ),
        // inovalley-kw9015b.c: OOK_PULSE_PPM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 4800.0, 10000.0)
            },
            kw9015b,
        ),
        // interlogix.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 61.0,
                ..OokSpec::ppm(122.0, 244.0, 0.0, 500.0)
            },
            interlogix,
        ),
        // lacrosse_tx141x.c: OOK_PULSE_PWM, sync_width 833
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 104.25,
                sync_us: 833.0,
                ..OokSpec::pwm(208.0, 417.0, 625.0, 1700.0)
            },
            lacrosse_tx141x,
        ),
        // lightwave_rf.c: OOK_PULSE_PPM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 312.5,
                ..OokSpec::ppm(250.0, 1250.0, 0.0, 1500.0)
            },
            lightwave_rf,
        ),
        // markisol.c: OOK_PULSE_PWM, sync_width 5628 (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 176.0,
                sync_us: 5628.0,
                ..OokSpec::pwm(368.0, 704.0, 2000.0, 2000.0)
            },
            markisol,
        ),
        // megacode.c: OOK_PULSE_PCM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::pcm(1000.0, 9000.0, 20000.0)
            },
            megacode,
        ),
        // nexa.c: OOK_PULSE_PPM, sync_width 2650
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                sync_us: 2650.0,
                ..OokSpec::ppm(270.0, 1300.0, 1500.0, 2800.0)
            },
            nexa,
        ),
        // newkaku.c: OOK_PULSE_PPM, sync_width 2650
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                sync_us: 2650.0,
                ..OokSpec::ppm(300.0, 1400.0, 0.0, 3200.0)
            },
            newkaku,
        ),
    ]
}
