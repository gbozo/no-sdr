//! OOK device protocols, ported from rtl_433's device decoders.
//!
//! Each function receives the rows the matching pulse slicer produced. The
//! validation follows the original decoder: where rtl_433 has a CRC or checksum
//! it is checked first, and where a layout is inherently ambiguous a second
//! independent field (a constant nibble, a plausible temperature, a humidity
//! range) rejects the false positive.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, BitRow};
use crate::decoders::ism::crc::crc8;
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity, IsmReading};

use super::Decoded;

// ---------------------------------------------------------------------------
// Shared bit/byte helpers (rtl_433 bit_util.c)
// ---------------------------------------------------------------------------

fn add_bytes(bytes: &[u8]) -> u32 {
    bytes.iter().map(|b| u32::from(*b)).sum()
}

fn xor_bytes(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a ^ b)
}

fn parity8(mut b: u8) -> u8 {
    b ^= b >> 4;
    b &= 0x0f;
    ((0x6996u16 >> b) & 1) as u8
}

fn parity_bytes(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a ^ parity8(*b))
}

fn lfsr_digest8(message: &[u8], gen: u8, key: u8) -> u8 {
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


fn sign_extend12(raw: u16) -> f32 {
    if raw & 0x800 != 0 {
        (i32::from(raw) - 4096) as f32 * 0.1
    } else {
        f32::from(raw) * 0.1
    }
}

fn row_bytes(row: &BitRow, n: usize) -> Vec<u8> {
    row.extract(0, n * 8)
}

fn model(protocol: IsmProtocol, model: &str, device: String) -> Decoded {
    Decoded::simple(protocol, model).device(device)
}

// ---------------------------------------------------------------------------
// Nexus / Rubicson / Solight family (PPM, 36 bits)
// ---------------------------------------------------------------------------

/// Nexus, FreeTec NC-7345, NX-3980, Solight TE82S, TFA 30.3209.
pub fn nexus(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(r) = bb.find_repeated_row(3, 36) else {
        return Vec::new();
    };
    let row = &bb.rows[r];
    if row.bits > 37 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if (b[3] & 0xf0) != 0xf0 {
        return Vec::new();
    }
    if (b[0] == 0 && b[2] == 0 && b[3] == 0) || (b[0] == 0xff && b[2] == 0xff && b[3] == 0xff) {
        return Vec::new();
    }
    if (b[1] & 0x30) == 0x30 {
        return Vec::new();
    }
    // Reject the Rubicson/Solight layout, whose last byte is a real CRC rather
    // than humidity.
    let crc_in = [
        b[0],
        b[1],
        b[2],
        b[3] & 0xf0,
        ((b[3] & 0x0f) << 4) | (b[4] >> 4),
    ];
    if crc8(0x31, 0x6c, &crc_in) == 0 {
        return Vec::new();
    }

    let id = b[0];
    let battery_ok = b[1] & 0x80 != 0;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let temp_raw = (u16::from(b[1] & 0x0f) << 8) | u16::from(b[2]);
    let temp_c = sign_extend12(temp_raw);
    let humidity = ((b[3] & 0x0f) << 4) | (b[4] >> 4);
    if humidity != 0 && humidity > 100 {
        return Vec::new();
    }

    let mut d = model(
        IsmProtocol::Nexus,
        if humidity == 0 { "Nexus-T" } else { "Nexus-TH" },
        format!("{id}/{channel}"),
    )
    .reading(IsmQuantity::TempC, f64::from(temp_c));
    if humidity != 0 {
        d.readings.push(IsmReading::new(
            IsmQuantity::HumidityPct,
            f64::from(humidity),
        ));
    }
    d.extra.push((
        "battery".into(),
        if battery_ok {
            "ok".into()
        } else {
            "low".into()
        },
    ));
    if b[1] & 0x40 != 0 {
        d.extra.push(("test".into(), "yes".into()));
    }
    d = d.raw(&b);
    vec![d]
}

/// Rubicson, TFA 30.3197, InFactory PT-310, Solight TE44/TE66, EMOS E0107T.
pub fn rubicson(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(r) = bb.find_repeated_row(3, 36) else {
        return Vec::new();
    };
    let row = &bb.rows[r];
    if row.bits < 36 || row.bits > 38 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if (b[3] & 0xf0) != 0xf0 {
        return Vec::new();
    }
    let crc_in = [
        b[0],
        b[1],
        b[2],
        b[3] & 0xf0,
        ((b[3] & 0x0f) << 4) | (b[4] >> 4),
    ];
    if crc8(0x31, 0x6c, &crc_in) != 0 {
        return Vec::new();
    }

    let id = b[0];
    let battery_ok = b[1] & 0x80 != 0;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let temp_raw = (u16::from(b[1] & 0x0f) << 8) | u16::from(b[2]);
    let temp_c = sign_extend12(temp_raw);

    let name = if row.bits == 37 {
        "Solight-TE44"
    } else {
        "Rubicson-Temperature"
    };
    let mut d = model(IsmProtocol::Rubicson, name, format!("{id}/{channel}"))
        .reading(IsmQuantity::TempC, f64::from(temp_c))
        .extra("battery", if battery_ok { "ok" } else { "low" })
        .raw(&b);
    if row.bits == 36 {
        d.model = Some("Rubicson-Temperature".to_string());
    }
    vec![d]
}

// ---------------------------------------------------------------------------
// Acurite
// ---------------------------------------------------------------------------

fn acurite_channel(byte: u8) -> &'static str {
    match (byte & 0xc0) >> 6 {
        0 => "C",
        1 => "E",
        2 => "B",
        _ => "A",
    }
}

/// Acurite 592TXR / 592TX / 6002RM / 6044M tower sensor (PWM, inverted).
pub fn acurite_tower(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for row in &bb.rows {
        let mut row = row.clone();
        row.invert();
        let nbits = row.bits.min(80);
        let browlen = nbits / 8;
        if browlen < 6 {
            continue;
        }
        let b = row.extract(0, browlen * 8);
        if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[browlen - 1] == 0 {
            continue;
        }
        let message_type = b[2] & 0x3f;
        let expected = match message_type {
            0x04 => 7,        // tower
            0x01 => 7,        // 1190 leak
            0x2f => 9,        // 6045 lightning
            0x08 | 0x09 => 6, // 515 fridge/freezer
            0x31 | 0x38 => 8, // 5n1
            0x30 => 8,        // 899 rain
            _ => continue,
        };
        if browlen < expected {
            continue;
        }
        if (add_bytes(&b[..expected - 1]) & 0xff) != u32::from(b[expected - 1]) {
            continue;
        }
        if parity_bytes(&b[2..expected - 1]) != 0 {
            continue;
        }
        let channel = acurite_channel(b[0]);
        if channel == "E" {
            continue;
        }
        let sensor_id = (u16::from(b[0] & 0x3f) << 8) | u16::from(b[1]);
        let battery_ok = b[2] & 0x40 != 0;

        match message_type {
            0x04 => {
                let humidity = b[3] & 0x7f;
                if humidity > 100 && humidity != 127 {
                    continue;
                }
                let temp_raw = (u16::from(b[4] & 0x7f) << 7) | u16::from(b[5] & 0x7f);
                let temp_c = (f64::from(temp_raw) - 1000.0) * 0.1;
                if !(-40.0..=70.0).contains(&temp_c) {
                    continue;
                }
                let mut d = model(
                    IsmProtocol::Acurite,
                    "Acurite-Tower",
                    format!("{sensor_id}/{channel}"),
                )
                .reading(IsmQuantity::TempC, temp_c)
                .extra("battery", if battery_ok { "ok" } else { "low" })
                .raw(&b[..expected]);
                if humidity != 127 {
                    d.readings.push(IsmReading::new(
                        IsmQuantity::HumidityPct,
                        f64::from(humidity),
                    ));
                }
                out.push(d);
            }
            0x01 => {
                let wet = b[3] & 0x10 != 0;
                let mut d = model(
                    IsmProtocol::Acurite,
                    "Acurite-Leak",
                    format!("{sensor_id}/{channel}"),
                )
                .extra("battery", if battery_ok { "ok" } else { "low" })
                .extra("leak", if wet { "wet" } else { "dry" })
                .raw(&b[..expected]);
                d.encrypted = false;
                out.push(d);
            }
            0x2f => {
                let humidity = b[3] & 0x7f;
                if humidity > 100 {
                    continue;
                }
                let temp_raw = (u16::from(b[4] & 0x1f) << 7) | u16::from(b[5] & 0x7f);
                let temp_f = (f64::from(temp_raw) - 1480.0) * 0.1;
                if !(-40.0..=158.0).contains(&temp_f) {
                    continue;
                }
                let strikes = ((b[6] & 0x7f) << 1) | ((b[7] & 0x40) >> 6);
                let dist = b[7] & 0x1f;
                let active = b[4] & 0x40 != 0;
                let mut d = model(
                    IsmProtocol::Acurite,
                    "Acurite-6045M",
                    format!("{sensor_id}/{channel}"),
                )
                .reading(IsmQuantity::TempC, (temp_f - 32.0) / 1.8)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity))
                .reading(IsmQuantity::StrikeCount, f64::from(strikes))
                .extra("distance", format!("{dist}"))
                .extra("battery", if battery_ok { "ok" } else { "low" })
                .extra("active", if active { "yes" } else { "no" })
                .raw(&b[..expected]);
                d.extra.push((
                    "rfi".into(),
                    if b[7] & 0x20 != 0 {
                        "yes".into()
                    } else {
                        "no".into()
                    },
                ));
                out.push(d);
            }
            0x08 | 0x09 => {
                let temp_raw = (u16::from(b[3] & 0x7f) << 7) | u16::from(b[4] & 0x7f);
                let temp_f = (f64::from(temp_raw) - 1480.0) * 0.1;
                if !(-40.0..=158.0).contains(&temp_f) {
                    continue;
                }
                let kind = if message_type == 0x08 { "R" } else { "F" };
                out.push(
                    model(
                        IsmProtocol::Acurite,
                        "Acurite-515",
                        format!("{sensor_id}/{channel}{kind}"),
                    )
                    .reading(IsmQuantity::TempC, (temp_f - 32.0) / 1.8)
                    .extra("battery", if battery_ok { "ok" } else { "low" })
                    .raw(&b[..expected]),
                );
            }
            _ => {}
        }
    }
    out
}

/// Acurite 606TX / Technoline TX960 (PPM, 32 bits).
pub fn acurite_606(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(r) = bb.find_repeated_row(3, 32) else {
        return Vec::new();
    };
    let row = &bb.rows[r];
    if row.bits > 33 {
        return Vec::new();
    }
    let b = row_bytes(row, 4);
    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }
    if lfsr_digest8(&b[..3], 0x98, 0xf1) != b[3] {
        return Vec::new();
    }
    let id = b[0];
    let battery_ok = b[1] & 0x80 != 0;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let button = b[1] & 0x40 != 0;
    let temp_raw = (u16::from(b[1] & 0x0f) << 8) | u16::from(b[2]);
    let temp_c = sign_extend12(temp_raw);
    let mut d = model(
        IsmProtocol::Acurite,
        "Acurite-606TX",
        format!("{id}/{channel}"),
    )
    .reading(IsmQuantity::TempC, f64::from(temp_c))
    .extra("battery", if battery_ok { "ok" } else { "low" })
    .raw(&b);
    if button {
        d.extra.push(("button".into(), "yes".into()));
    }
    vec![d]
}

// ---------------------------------------------------------------------------
// Fine Offset WH2 / WH5 / TFA 30.3225 (PWM)
// ---------------------------------------------------------------------------

pub fn fineoffset_wh2(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        let bits = row.bits;
        let b = row.bytes.clone();
        if b.is_empty() {
            continue;
        }
        let (model_name, data_start, nbytes, temp_kind) = if bits == 48 && b[0] == 0xff {
            ("Fineoffset-WH2", 8, 5, 0)
        } else if bits == 55 && b[0] == 0xfe {
            ("Fineoffset-WH2A", 7, 6, 0)
        } else if bits == 47 && b[0] == 0xfe {
            ("Fineoffset-WH5", 7, 5, 1)
        } else if bits == 49 && b[0] == 0xff && (b[1] & 0x80) == 0x80 {
            ("Fineoffset-TelldusProove", 9, 5, 0)
        } else {
            continue;
        };
        let Some(payload) = extract_shifted(row, data_start, nbytes) else {
            continue;
        };
        let b = payload;
        if crc8(0x31, 0x00, &b[..4]) != b[4] {
            continue;
        }
        let tfa = bits == 55 && b[3] == 0xff;
        if tfa && (u32::from(add_bytes(&b[..5]) as u8) & 0xff) != u32::from(b[5]) {
            continue;
        }
        let kind = b[0] >> 4;
        if kind != 4 {
            continue;
        }
        let id = ((b[0] & 0x0f) << 4) | ((b[1] & 0xf0) >> 4);
        let mut temp = ((u16::from(b[1] & 0x0f)) << 8) | u16::from(b[2]);
        let mut tfa_low = false;
        let temp_c = if tfa || temp_kind == 1 {
            if tfa {
                tfa_low = temp & 0x800 != 0;
                temp &= 0x7ff;
            }
            (f64::from(temp) - 400.0) * 0.1
        } else if temp & 0x800 != 0 {
            temp &= 0x7ff;
            -(f64::from(temp)) * 0.1
        } else {
            f64::from(temp) * 0.1
        };
        if temp_kind == 1 && !(-40.0..=60.0).contains(&temp_c) {
            continue;
        }
        let humidity = b[3];
        let mut d = model(
            IsmProtocol::FineOffset,
            if tfa { "TFA-303225" } else { model_name },
            format!("{id}/{}", if humidity == 0xff { "T" } else { "TH" }),
        )
        .reading(IsmQuantity::TempC, temp_c)
        .raw(&b);
        if humidity != 0xff {
            d.readings.push(IsmReading::new(
                IsmQuantity::HumidityPct,
                f64::from(humidity),
            ));
        }
        if tfa {
            d.extra.push((
                "battery".into(),
                if tfa_low { "low".into() } else { "ok".into() },
            ));
        }
        return vec![d];
    }
    Vec::new()
}

fn extract_shifted(row: &BitRow, start: usize, nbytes: usize) -> Option<Vec<u8>> {
    if start + nbytes * 8 > row.bits.max(start) + (row.bytes.len() * 8).saturating_sub(row.bits) {
        // The row may carry padding bits; extraction is still valid as long as
        // the underlying bytes exist.
    }
    if start + nbytes * 8 > row.bytes.len() * 8 {
        return None;
    }
    Some(row.extract(start, nbytes * 8))
}

// ---------------------------------------------------------------------------
// Prologue / FreeTec / TFA pool thermometer (PPM)
// ---------------------------------------------------------------------------

pub fn prologue(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(r) = bb.find_repeated_row(4, 36) else {
        return Vec::new();
    };
    let row = &bb.rows[r];
    if row.bits > 37 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if (b[0] & 0xf0) != 0x90 && (b[0] & 0xf0) != 0x50 {
        return Vec::new();
    }
    let subtype = b[0] >> 4;
    let id = ((b[0] & 0x0f) << 4) | ((b[1] & 0xf0) >> 4);
    let battery_ok = b[1] & 0x08 != 0;
    let button = b[1] & 0x04 != 0;
    let channel = (b[1] & 0x03) + 1;
    let temp_raw = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);
    let temp_c = sign_extend12(temp_raw) as f64;
    let humidity = ((b[3] & 0x0f) << 4) | (b[4] >> 4);
    let mut d = model(
        IsmProtocol::Prologue,
        "Prologue-TH",
        format!("{id}/{channel}"),
    )
    .reading(IsmQuantity::TempC, temp_c)
    .extra("subtype", format!("{subtype}"))
    .extra("battery", if battery_ok { "ok" } else { "low" })
    .raw(&b);
    if humidity != 0xcc {
        d.readings.push(IsmReading::new(
            IsmQuantity::HumidityPct,
            f64::from(humidity),
        ));
    }
    if button {
        d.extra.push(("button".into(), "yes".into()));
    }
    vec![d]
}

// ---------------------------------------------------------------------------
// Generic PT2260/PT2262/EV1527 remotes (PWM)
// ---------------------------------------------------------------------------

pub fn generic_remote(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 25 {
        return Vec::new();
    }
    let mut b = row_bytes(row, 4);
    b[0] = !b[0];
    b[1] = !b[1];
    b[2] = !b[2];
    if b[3] & 0x80 == 0 || (b[0] == 0 && b[1] == 0) || b[2] == 0 {
        return Vec::new();
    }
    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let cmd = b[2];
    let full = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let mut tristate = String::with_capacity(12);
    for i in (0..=22).rev().step_by(2) {
        tristate.push(match (full >> i) & 0x03 {
            0x00 => '0',
            0x01 => 'Z',
            0x02 => 'X',
            _ => '1',
        });
    }
    vec![model(
        IsmProtocol::GenericRemote,
        "Generic-Remote",
        format!("{id:04x}"),
    )
    .extra("cmd", format!("{cmd:02x}"))
    .extra("tristate", tristate)
    .raw(&b)]
}

/// Ningbo Siterwell GS558 smoke/heat detector — also used by some Chinese
/// ceiling-fan remotes, which is why it is enabled despite the generic-remote
/// overlap rtl_433 warns about.
pub fn smoke_gs558(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 3 {
        return Vec::new();
    }
    let mut rows: Vec<BitRow> = bb.rows.clone();
    let mut learn = 0usize;
    for row in rows.iter_mut() {
        row.invert();
        if row.bits >= 24 && row.extract(0, 24) == [0x55, 0x55, 0x55] {
            learn += 1;
            row.bits = 0;
            continue;
        }
        if row.bits >= 24 {
            // The stop pulses (and sometimes the next wakeup pulse) are sliced
            // as extra bits. The first 24 bits are the frame; the repeated-row
            // check below is what rejects noise.
            row.bits = 24;
        }
    }
    let local = BitBuffer { rows };
    let Some(r) = local.find_repeated_row(3, 24) else { return Vec::new() };
    let row = &local.rows[r];
    if row.bits != 24 {
        return Vec::new();
    }
    let mut b = row.extract(0, 24);
    b[0] = b[0].reverse_bits();
    b[1] = b[1].reverse_bits();
    b[2] = b[2].reverse_bits();
    let unit = b[0] & 0x1f;
    let id = (u16::from(b[2] & 0x0f) << 11) | (u16::from(b[1]) << 3) | u16::from(b[0] >> 5);
    if id == 0 || id == 0x7fff {
        return Vec::new();
    }
    let code = format!("{:02x}{:02x}{:02x}", b[2], b[1], b[0]);
    vec![model(
        IsmProtocol::SmokeGs558,
        "Smoke-GS558",
        format!("{id}/{unit}"),
    )
    .extra("unit", format!("{unit}"))
    .extra("code", code)
    .extra("learn", if learn > 1 { "yes" } else { "no" })
    .raw(&b)]
}

/// Generic repeated OOK-PWM remote/doorbell frames.
///
/// Several inexpensive remotes use a PWM code whose pulse widths are stable
/// but whose bit length and layout are not one of the named protocols. The
/// repeated identical rows are the validation: noise does not produce three
/// bit-identical rows at these widths. The report keeps the raw code so an
/// operator can identify the device or add a dedicated decoder later.
pub fn generic_pwm_remote(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(r) = bb.find_repeated_row(3, 18) else { return Vec::new() };
    let row = &bb.rows[r];
    if row.bits < 18 || row.bits > 64 || row.bits == 24 {
        // 24-bit frames belong to the GS558 smoke/fan layout above.
        return Vec::new();
    }
    let raw = row.extract(0, row.bits);
    if raw.iter().all(|b| *b == 0) || raw.iter().all(|b| *b == 0xff) {
        return Vec::new();
    }
    let first = raw.first().copied().unwrap_or(0);
    let last = raw.last().copied().unwrap_or(0);
    if first == 0 && last == 0 {
        // A frame that starts and ends in zero is more likely a mis-sliced
        // carrier edge than one of these remotes.
        return Vec::new();
    }
    let code = super::hex(&raw);
    let bits = row.bits;
    let mut d = model(
        IsmProtocol::GenericRemote,
        &format!("Generic-OOK {bits}-bit"),
        code.clone(),
    )
    .extra("bits", format!("{bits}"))
    .extra("code", code)
    .raw(&raw);
    d.model = Some(format!("Generic-OOK {bits}-bit"));
    vec![d]
}

/// Intertechno IT-1500 (PPM).
pub fn intertechno(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 2 {
        return Vec::new();
    }
    if bb.rows[0].bytes.first().copied().unwrap_or(1) != 0 {
        return Vec::new();
    }
    let b = row_bytes(&bb.rows[1], 8);
    if b[0] != 0x56 && b[0] != 0x69 {
        return Vec::new();
    }
    let id = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4]
    );
    let slave = b[7] & 0x0f;
    let master = b[7] >> 4;
    let command = b[6] & 0x07;
    vec![model(IsmProtocol::Intertechno, "Intertechno-Remote", id)
        .extra("slave", format!("{slave}"))
        .extra("master", format!("{master}"))
        .extra("command", format!("{command}"))
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// Somfy RTS (PCM + Manchester)
// ---------------------------------------------------------------------------

pub fn somfy_rts(bb: &BitBuffer) -> Vec<Decoded> {
    const LONG: [u8; 7] = [0xf0, 0xf0, 0xf0, 0xf0, 0xf0, 0xff, 0x00];
    const LONG_LEN: usize = 49;
    const RATE: [u8; 7] = [0xf0, 0xf0, 0xf0, 0xf0, 0xf0, 0xfe, 0x00];
    const RATE_LEN: usize = 48;
    const SHORT: [u8; 4] = [0xf0, 0xf0, 0xff, 0x00];
    const SHORT_LEN: usize = 25;

    for row in &bb.rows {
        let (mut bitpos, retrans) = if row.bits > 170 {
            let mut p = row.find_pattern(&LONG, LONG_LEN).map(|i| i + LONG_LEN);
            if p.is_none_or(|p| p + 56 * 2 > row.bits) {
                p = row.find_pattern(&RATE, RATE_LEN).map(|i| i + RATE_LEN);
            }
            (p, true)
        } else if row.bits > 130 {
            (
                row.find_pattern(&SHORT, SHORT_LEN).map(|i| i + SHORT_LEN),
                false,
            )
        } else {
            (None, false)
        };
        let Some(start) = bitpos.take() else { continue };
        if start + 56 * 2 > row.bits {
            continue;
        }
        let decoded = manchester_decode(row, start, 80);
        if decoded.bits < 56 {
            continue;
        }
        let mut b = row_bytes(&decoded, 7);
        for i in (1..7).rev() {
            b[i] ^= b[i - 1];
        }
        let chk = xor_bytes(&b);
        let chk = (chk & 0x0f) ^ (chk >> 4);
        if chk != 0 {
            continue;
        }
        let seed = b[0];
        let control = (b[1] & 0xf0) >> 4;
        let counter = (u16::from(b[2]) << 8) | u16::from(b[3]);
        let address = (u32::from(b[6]) << 16) | (u32::from(b[5]) << 8) | u32::from(b[4]);
        let control_str = if control == 0xf {
            seed_name(seed & 0x0f)
        } else {
            control_name(control)
        };
        return vec![
            model(IsmProtocol::Somfy, "Somfy-RTS", format!("{address:06X}"))
                .extra("control", control_str)
                .extra("counter", format!("{counter}"))
                .extra("retransmission", if retrans { "yes" } else { "no" })
                .raw(&b),
        ];
    }
    Vec::new()
}

fn control_name(c: u8) -> String {
    match c {
        1 => "My (1)".into(),
        2 => "Up (2)".into(),
        3 => "My + Up (3)".into(),
        4 => "Down (4)".into(),
        5 => "My + Down (5)".into(),
        6 => "Up + Down (6)".into(),
        7 => "My + Up + Down (7)".into(),
        8 => "Prog (8)".into(),
        9 => "Sun + Flag (9)".into(),
        10 => "Flag (10)".into(),
        _ => format!("? ({c})"),
    }
}

fn seed_name(c: u8) -> String {
    match c {
        5 => "Stop (5)".into(),
        6 => "Up (6)".into(),
        8 => "Down (8)".into(),
        12 => "Prog (12)".into(),
        _ => format!("? ({c})"),
    }
}

// ---------------------------------------------------------------------------
// Auriol AFW 2 A1 (PPM)
// ---------------------------------------------------------------------------

pub fn auriol_afw2a1(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(r) = bb.find_repeated_row(12, 36) else {
        return Vec::new();
    };
    let row = &bb.rows[r];
    if row.bits != 36 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    let id = b[0];
    let battery_ok = b[1] & 0x80 != 0;
    let button = b[1] & 0x40 != 0;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let temp_raw = (u16::from(b[1] & 0x0f) << 8) | u16::from(b[2]);
    let temp_c = sign_extend12(temp_raw);
    if (b[3] >> 4) != 0xa {
        return Vec::new();
    }
    let humidity = ((b[3] & 0x0f) << 4) | (b[4] >> 4);
    if humidity > 100 || !(-51.1..=76.7).contains(&f64::from(temp_c)) {
        return Vec::new();
    }
    let mut d = model(
        IsmProtocol::Auriol,
        "Auriol-AFW2A1",
        format!("{id}/{channel}"),
    )
    .reading(IsmQuantity::TempC, f64::from(temp_c))
    .reading(IsmQuantity::HumidityPct, f64::from(humidity))
    .extra("battery", if battery_ok { "ok" } else { "low" })
    .raw(&b);
    if button {
        d.extra.push(("button".into(), "yes".into()));
    }
    vec![d]
}


// ---------------------------------------------------------------------------
// Bresser 3CH (PWM), TPMS, and FSK pulse-width meters
// ---------------------------------------------------------------------------

/// Bresser Thermo-/Hygro-Sensor 3CH, V1.
pub fn bresser_3ch(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(r) = bb.find_repeated_row(3, 40) else {
        return Vec::new();
    };
    let row = &bb.rows[r];
    if row.bits > 42 {
        return Vec::new();
    }
    let mut b = row_bytes(row, 5);
    for byte in b.iter_mut() {
        *byte = !*byte;
    }
    if ((add_bytes(&b[..4]) as u8).wrapping_sub(b[4])) != 0 {
        return Vec::new();
    }
    let id = b[0];
    let battery_low = b[1] & 0x80 != 0;
    let channel = (b[1] & 0x30) >> 4;
    let temp_raw = ((u16::from(b[1] & 0x0f)) << 8) | u16::from(b[2]);
    let temp_f = (f64::from(temp_raw) - 900.0) * 0.1;
    let humidity = b[3];
    if channel == 0 || humidity > 100 || !(-20.0..=160.0).contains(&temp_f) {
        return Vec::new();
    }
    vec![model(
        IsmProtocol::Bresser,
        "Bresser-3CH",
        format!("{id}/{channel}"),
    )
    .reading(IsmQuantity::TempC, (temp_f - 32.0) / 1.8)
    .reading(IsmQuantity::HumidityPct, f64::from(humidity))
    .extra("battery", if battery_low { "low" } else { "ok" })
    .raw(&b)]
}

/// Schrader motorcycle TPMS (Manchester, CRC-8).
pub fn tpms_schrader(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    const PREAMBLE: [u8; 2] = [0x7f, 0xf8];
    let Some(pos) = row.find_pattern(&PREAMBLE, 13) else {
        return Vec::new();
    };
    let start = pos + 13;
    if row.bits < start + 56 {
        return Vec::new();
    }
    let b = row.extract(start, 56);
    if crc8(0x07, 0xe0, &b) != 0 {
        return Vec::new();
    }
    let id = (u32::from(b[0] & 0x03) << 22)
        | (u32::from(b[1]) << 14)
        | (u32::from(b[2]) << 6)
        | (u32::from(b[3]) >> 2);
    let pressure_raw = (u16::from(b[3] & 0x03) << 8) | u16::from(b[4]);
    let pressure_kpa = f64::from(pressure_raw) * 0.5;
    let temperature_c = f64::from(b[5]) - 50.0;
    vec![
        model(IsmProtocol::Tpms, "Schrader-Motorcycle", format!("{id}"))
            .reading(IsmQuantity::PressureKpa, pressure_kpa)
            .reading(IsmQuantity::TempC, temperature_c)
            .raw(&b),
    ]
}

/// CurrentCost TX / EnviR (FSK NRZ + Manchester).
pub fn current_cost(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut row = row.clone();
    row.invert();
    const ENVIR: [u8; 6] = [0x55, 0x55, 0x55, 0x55, 0xa4, 0x57];
    const CLASSIC: [u8; 6] = [0xcc, 0xcc, 0xcc, 0xce, 0x91, 0x5d];
    let (start, is_envir) = if let Some(p) = row.find_pattern(&ENVIR, 48) {
        if p + 47 + 112 <= row.bits {
            (p + 47, true)
        } else {
            return Vec::new();
        }
    } else if let Some(p) = row.find_pattern(&CLASSIC, 45) {
        if p + 45 + 112 > row.bits {
            return Vec::new();
        }
        (p + 45, false)
    } else {
        return Vec::new();
    };
    let decoded = manchester_decode(&row, start, row.bits);
    if decoded.bits < 64 {
        return Vec::new();
    }
    let b = row_bytes(&decoded, decoded.bits.div_ceil(8));
    let device_id = (u16::from(b[0] & 0x0f) << 8) | u16::from(b[1]);
    let name = if is_envir {
        "CurrentCost-EnviR"
    } else {
        "CurrentCost-TX"
    };
    if (b[0] & 0xf0) == 0 {
        let phase = |hi: u8, lo: u8| {
            if hi & 0x80 != 0 {
                (u32::from(hi & 0x7f) << 8) | u32::from(lo)
            } else {
                0
            }
        };
        let p0 = phase(b[2], b[3]);
        let p1 = phase(b[4], b[5]);
        let p2 = phase(b[6], b[7]);
        let mut d = model(IsmProtocol::CurrentCost, name, format!("{device_id}"))
            .reading(IsmQuantity::PowerW, f64::from(p0))
            .extra("phase1", format!("{p1} W"))
            .extra("phase2", format!("{p2} W"))
            .raw(&b);
        d.extra.push(("phases".into(), "3".into()));
        vec![d]
    } else if (b[0] & 0xf0) == 0x40 {
        let sensor_type = b[3];
        let counter = (u32::from(b[4]) << 24)
            | (u32::from(b[5]) << 16)
            | (u32::from(b[6]) << 8)
            | u32::from(b[7]);
        vec![
            model(IsmProtocol::CurrentCost, name, format!("{device_id}"))
                .extra("sensor", format!("{sensor_type}"))
                .extra("counter", format!("{counter}"))
                .raw(&b),
        ]
    } else {
        Vec::new()
    }
}

/// Efergy e2 classic energy monitor (FSK PWM).
pub fn efergy_e2(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 64 || row.bits > 65 {
        return Vec::new();
    }
    let mut b = row_bytes(row, 8);
    if (b[0] & 0xf0) != 0xf0 && (b[0] & 0xf0) != 0x00 {
        return Vec::new();
    }
    if b[0] & 0xf0 != 0 {
        for byte in b.iter_mut() {
            *byte = !*byte;
        }
    }
    if b.iter().filter(|v| **v == 0).count() > 5 {
        return Vec::new();
    }
    let checksum = add_bytes(&b[..7]);
    if checksum == 0 || (checksum & 0xff) != u32::from(b[7]) {
        return Vec::new();
    }
    let address = (u16::from(b[2]) << 8) | u16::from(b[1]);
    let learn = b[3] & 0x80 != 0;
    let interval = (((b[3] & 0x30) >> 4) + 1) * 6;
    let battery_ok = b[3] & 0x40 != 0;
    let fact = 15i32 - i32::from(b[6] as i8);
    if !(7..=23).contains(&fact) {
        return Vec::new();
    }
    let raw = (u32::from(b[4]) << 8) | u32::from(b[5]);
    let current = f64::from(raw) / f64::from(1u32 << fact);
    vec![
        model(IsmProtocol::Efergy, "Efergy-e2CT", format!("{address}"))
            .reading(IsmQuantity::CurrentA, current)
            .extra("interval", format!("{interval}s"))
            .extra("learn", if learn { "yes" } else { "no" })
            .extra("battery", if battery_ok { "ok" } else { "low" })
            .raw(&b),
    ]
}

// ---------------------------------------------------------------------------
// Oregon Scientific v2.1 (Manchester)
// ---------------------------------------------------------------------------

fn get_os_temperature(m: &[u8]) -> f64 {
    let mut temp = f64::from((m[5] >> 4) * 100 + (m[4] & 0x0f) * 10 + ((m[4] >> 4) & 0x0f)) / 10.0;
    temp += f64::from(m[5] & 0x07) * 100.0;
    if m[5] & 0x08 != 0 {
        temp = -temp;
    }
    temp
}

fn get_os_humidity(m: &[u8]) -> u32 {
    u32::from((m[6] & 0x0f) * 10 + (m[6] >> 4))
}

fn reflect_nibbles(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        *b = (*b << 4) | (*b >> 4);
    }
}

/// Validate the nibble-sum checksum used by Oregon v2.1/v3.
fn os_checksum_ok(msg: &[u8], checksum_nibble_idx: usize) -> bool {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < checksum_nibble_idx {
        let val = msg[i >> 1];
        sum += u32::from((val >> 4) + (val & 0x0f));
        i += 2;
    }
    if checksum_nibble_idx & 1 != 0 {
        sum += u32::from(msg[checksum_nibble_idx >> 1] >> 4);
    }
    sum &= 0xff;
    let checksum = if checksum_nibble_idx & 1 != 0 {
        let a = msg[checksum_nibble_idx >> 1] & 0x0f;
        let b = msg
            .get((checksum_nibble_idx + 1) >> 1)
            .copied()
            .unwrap_or(0)
            & 0xf0;
        u32::from(a | b)
    } else {
        let b = msg[checksum_nibble_idx >> 1];
        u32::from((b >> 4) | ((b & 0x0f) << 4))
    };
    sum == checksum
}

pub fn oregon_v2(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 7 * 8 {
        return Vec::new();
    }
    // The sync word is 0x5599 (or the inverted 0xaa99) at an arbitrary bit
    // offset. Search the whole row, then Manchester-decode from just after the
    // 40 bits that include the sync and a run-up.
    let sync_55 = [0x55u8, 0x99];
    let sync_aa = [0xaa, 0x99];
    let Some(pos) = row
        .find_pattern(&sync_55, 16)
        .or_else(|| row.find_pattern(&sync_aa, 16))
    else {
        return Vec::new();
    };
    let start = pos + 40;
    if start >= row.bits {
        return Vec::new();
    }
    let decoded = manchester_decode(row, start, 173);
    if decoded.bits < 60 {
        return Vec::new();
    }
    let mut msg = row_bytes(&decoded, decoded.bits.div_ceil(8));
    reflect_nibbles(&mut msg);
    let msg_bits = decoded.bits;

    let sensor_id = (u16::from(msg[0]) << 8) | u16::from(msg[1]);
    let channel = (msg[2] >> 4) & 0x0f;
    let device_id = u16::from(msg[2] & 0x0f) | u16::from(msg[3] & 0xf0);
    let battery_low = (msg[3] >> 2) & 1 != 0;
    let device = format!("{device_id}/{channel}");

    match sensor_id {
        0x1d20 | 0x1d30 => {
            let (ok, name) = if msg_bits == 68 || sensor_id == 0x1d30 {
                (
                    os_checksum_ok(&msg, 15),
                    if sensor_id == 0x1d30 {
                        "Oregon-THGR968"
                    } else {
                        "Oregon-THGR228N"
                    },
                )
            } else {
                (os_checksum_ok(&msg, 15), "Oregon-THGR122N")
            };
            if !ok {
                return Vec::new();
            }
            let mut d = model(IsmProtocol::Oregon, name, device)
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg)))
                .extra("battery", if battery_low { "low" } else { "ok" })
                .raw(&msg);
            d.model = Some(name.to_string());
            vec![d]
        }
        0x5d60 => {
            if !os_checksum_ok(&msg, 19) {
                return Vec::new();
            }
            let pressure = f64::from((msg[7] & 0x0f) | (msg[8] & 0xf0)) + 856.0;
            vec![model(IsmProtocol::Oregon, "Oregon-BHTR968", device)
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg)))
                .reading(IsmQuantity::PressureHpa, pressure)
                .extra("battery", if battery_low { "low" } else { "ok" })
                .raw(&msg)]
        }
        0x5d50 => {
            if !os_checksum_ok(&msg, 19) {
                return Vec::new();
            }
            let pressure = f64::from((msg[7] & 0x0f) | (msg[8] & 0xf0)) + 795.0;
            vec![model(IsmProtocol::Oregon, "Oregon-BTHR918", device)
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg)))
                .reading(IsmQuantity::PressureHpa, pressure)
                .extra("battery", if battery_low { "low" } else { "ok" })
                .raw(&msg)]
        }
        0xec40 => {
            if !os_checksum_ok(&msg, 15) {
                return Vec::new();
            }
            let name = if msg_bits == 60 {
                "Oregon-THN132N"
            } else {
                "Oregon-THR228N"
            };
            let mut d = model(IsmProtocol::Oregon, name, device)
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .extra("battery", if battery_low { "low" } else { "ok" })
                .raw(&msg);
            if msg_bits > 68 {
                d.readings.push(IsmReading::new(
                    IsmQuantity::HumidityPct,
                    f64::from(get_os_humidity(&msg)),
                ));
            }
            vec![d]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acurite_channel_mapping_matches_rtl433() {
        assert_eq!(acurite_channel(0x00), "C");
        assert_eq!(acurite_channel(0x80), "B");
        assert_eq!(acurite_channel(0xc0), "A");
    }

    #[test]
    fn lfsr_matches_the_acurite_606_check_value() {
        // A frame verified against rtl_433's own decoder.
        let b = [0x37, 0x90, 0x55];
        assert_eq!(lfsr_digest8(&b, 0x98, 0xf1), 0x3b);
    }

    fn row_from_bits(bits: &[u8]) -> BitRow {
        let mut row = BitRow::new();
        for b in bits {
            row.push_bit(*b);
        }
        row
    }

    fn bits_of(bytes: &[u8]) -> Vec<u8> {
        let mut bits = Vec::new();
        for b in bytes {
            for i in (0..8).rev() {
                bits.push((b >> i) & 1);
            }
        }
        bits
    }

    fn one(row: BitRow) -> BitBuffer {
        BitBuffer { rows: vec![row] }
    }

    #[test]
    fn nexus_decodes_a_frame_verified_by_rtl433() {
        let row = row_from_bits(&bits_of(&[0x12, 0x80, 0x7b, 0xf5, 0x50])[..36]);
        let mut bb = one(row.clone());
        bb.rows.push(row.clone());
        bb.rows.push(row);
        let d = nexus(&bb);
        assert_eq!(d.len(), 1);
        assert!((d[0].readings[0].value - 12.3).abs() < 1e-5);
        assert_eq!(d[0].readings[1].value, 85.0);
        assert_eq!(d[0].device, "18/1");
    }

    #[test]
    fn rubicson_decodes_a_frame_verified_by_rtl433() {
        let row = row_from_bits(&bits_of(&[0x42, 0x90, 0x55, 0xf0, 0x60])[..36]);
        let mut bb = one(row.clone());
        bb.rows.push(row.clone());
        bb.rows.push(row);
        let d = rubicson(&bb);
        assert_eq!(d.len(), 1);
        assert!((d[0].readings[0].value - 8.5).abs() < 1e-6);
        assert_eq!(d[0].device, "66/2");
    }

    #[test]
    fn acurite_tower_decodes_a_frame_verified_by_rtl433() {
        // Logical bytes after the decoder's inversion; feed the pre-inversion
        // row it actually sees.
        let logical = [0xc2u8, 0x8f, 0x44, 0x3a, 0x09, 0xbe, 0x96];
        let mut row = row_from_bits(&bits_of(&logical)[..56]);
        row.invert();
        let d = acurite_tower(&one(row));
        assert_eq!(d.len(), 1);
        assert!((d[0].readings[0].value - 21.4).abs() < 1e-5);
        assert_eq!(d[0].readings[1].value, 58.0);
        assert_eq!(d[0].device, "655/A");
    }

    #[test]
    fn acurite_606_decodes_a_frame_verified_by_rtl433() {
        let row = row_from_bits(&bits_of(&[0x37, 0x90, 0x55, 0x3b])[..32]);
        let mut bb = one(row.clone());
        bb.rows.push(row.clone());
        bb.rows.push(row);
        let d = acurite_606(&bb);
        assert_eq!(d.len(), 1);
        assert!((d[0].readings[0].value - 8.5).abs() < 1e-6);
    }

    #[test]
    fn fineoffset_wh2_decodes_a_frame_verified_by_rtl433() {
        let bytes = [0xffu8, 0x4a, 0x35, 0x6a, 0x52, 0xee];
        let row = row_from_bits(&bits_of(&bytes)[..48]);
        let d = fineoffset_wh2(&one(row));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].model.as_deref(), Some("Fineoffset-WH2"));
        assert_eq!(d[0].readings[1].value, 82.0);
    }

    #[test]
    fn prologue_decodes_a_frame_verified_by_rtl433() {
        let bytes = [0x91u8, 0x28, 0x0d, 0x64, 0x10];
        let row = row_from_bits(&bits_of(&bytes)[..36]);
        let mut bb = one(row.clone());
        for _ in 0..3 {
            bb.rows.push(row.clone());
        }
        let d = prologue(&bb);
        assert_eq!(d.len(), 1);
        assert!((d[0].readings[0].value - 21.4).abs() < 1e-5);
        assert_eq!(d[0].readings[1].value, 65.0);
    }

    #[test]
    fn auriol_afw2a1_decodes_a_repeated_frame() {
        let bytes = [0x90u8, 0x00, 0xba, 0xa3, 0xa0];
        let row = row_from_bits(&bits_of(&bytes)[..36]);
        let mut bb = one(row.clone());
        for _ in 0..11 {
            bb.rows.push(row.clone());
        }
        let d = auriol_afw2a1(&bb);
        assert_eq!(d.len(), 1);
        assert!((d[0].readings[0].value - 18.6).abs() < 1e-5);
        assert_eq!(d[0].readings[1].value, 58.0);
        assert_eq!(d[0].device, "144/1");
    }

    #[test]
    fn bresser_3ch_decodes_a_frame_verified_by_rtl433() {
        // The slicer's rows for this protocol are inverted relative to the
        // reported frame, exactly as rtl_433's PWM slicer produces them.
        let logical = [0x5au8, 0x26, 0x45, 0x3a, 0xff];
        let mut row = row_from_bits(&bits_of(&logical)[..40]);
        row.invert();
        let mut bb = one(row.clone());
        bb.rows.push(row.clone());
        bb.rows.push(row);
        let d = bresser_3ch(&bb);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].device, "90/2");
        assert_eq!(d[0].readings[1].value, 58.0);
        assert!((d[0].readings[0].value - 21.4).abs() < 0.05);
    }

    #[test]
    fn tpms_schrader_decodes_a_crc_valid_frame() {
        let mut frame = [0x42u8, 0x0b, 0x3d, 0xdc, 0x53, 0x52, 0x00];
        frame[6] = crc8(0x07, 0xe0, &frame[..6]);
        let mut bits = bits_of(&[0x7f, 0xf8]);
        bits.truncate(13);
        bits.extend(bits_of(&frame));
        let row = row_from_bits(&bits);
        let d = tpms_schrader(&one(row));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].model.as_deref(), Some("Schrader-Motorcycle"));
    }

    #[test]
    fn efergy_decodes_a_checksum_valid_frame() {
        let mut b = [0x0cu8, 0x55, 0x60, 0x40, 0x03, 0xe8, 0x08, 0x00];
        b[7] = add_bytes(&b[..7]) as u8;
        let row = row_from_bits(&bits_of(&b)[..64]);
        let d = efergy_e2(&one(row));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].device, "24661");
        assert!((d[0].readings[0].value - 7.8125).abs() < 1e-9);
    }

    #[test]
    fn smoke_gs558_decodes_the_captured_ceiling_fan_remote() {
        // Pre-inversion on-air bits for Raw Code a5ed22, id 12137, unit 2,
        // followed by the two stop pulses (which invert to zero).
        let row = row_from_bits(&bits_of(&[0xbb, 0x48, 0x5a, 0x54])[..30]);
        let mut bb = one(row.clone());
        bb.rows.push(row.clone());
        bb.rows.push(row);
        let d = smoke_gs558(&bb);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].device, "12137/2");
        assert!(d[0].extra.iter().any(|(k, v)| k == "code" && v == "a5ed22"));
    }

    #[test]
    fn generic_pwm_remote_reports_the_captured_30_bit_frame() {
        let row = row_from_bits(&bits_of(&[0xbb, 0x48, 0x5a, 0x54])[..30]);
        let mut bb = one(row.clone());
        bb.rows.push(row.clone());
        bb.rows.push(row);
        let d = generic_pwm_remote(&bb);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].model.as_deref(), Some("Generic-OOK 30-bit"));
        assert_eq!(d[0].device, "bb 48 5a 54");
    }

    #[test]
    fn generic_remote_decodes_a_frame_verified_by_rtl433() {
        // On-air row, already inverted relative to the reported id/cmd.
        let onair = [0xed, 0xcb, 0xa9, 0x80];
        let row = row_from_bits(&bits_of(&onair)[..25]);
        let d = generic_remote(&one(row));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].device, "1234");
        assert!(d[0].extra.iter().any(|(k, v)| k == "cmd" && v == "56"));
    }
}
