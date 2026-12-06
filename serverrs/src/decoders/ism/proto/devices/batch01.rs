//! Batch 1 of the native rtl_433 device port.
//!
//! These are the short, stateless OOK/FSK decoders from the start of the
//! upstream device list. Each function follows the corresponding
//! `src/devices/*.c` callback closely; the comments name the upstream file.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// silvercrest.c — Silvercrest remote
// ---------------------------------------------------------------------------
pub fn silvercrest(bb: &BitBuffer) -> Vec<Decoded> {
    const CMD_LU: [u8; 16] = [2, 3, 0, 1, 4, 5, 7, 6, 0xC, 0xD, 0xF, 0xE, 8, 9, 0xB, 0xA];
    let Some(row) = bb.rows.get(1) else {
        return Vec::new();
    };
    if row.bits != 33 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[0] != 0x7c || b[1] != 0x26 {
        return Vec::new();
    }
    let cmd = b[2] & 0x0F;
    if (b[3] & 0x0F) != CMD_LU[cmd as usize] {
        return Vec::new();
    }
    vec![make("Silvercrest-Remote")
        .extra("button", cmd.to_string())
        .raw(&b[..4])]
}

// ---------------------------------------------------------------------------
// elro_db286a.c — Elro DB286A doorbell
// ---------------------------------------------------------------------------
pub fn elro_db286a(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 5, 33) else {
        return Vec::new();
    };
    if row.bits != 33 {
        return Vec::new();
    }
    let b = row_bytes(row, 4);
    let id = format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3]);
    vec![make("Elro-DB286A").device(&id).raw(&b)]
}

// ---------------------------------------------------------------------------
// blyss.c — Blyss DC5-UK-WH
// ---------------------------------------------------------------------------
pub fn blyss(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits != 33 {
            continue;
        }
        let b = row_bytes(row, 5);
        let known = (b[0] == 0xce && b[1] == 0x8e && b[2] == 0x2a && b[3] == 0x6c && b[4] == 0x80)
            || (b[0] == 0xe7 && b[1] == 0x37 && b[2] == 0x7a && b[3] == 0x2c && b[4] == 0x80);
        if !known {
            continue;
        }
        let id = format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3]);
        return vec![make("Blyss-DC5ukwh").device(&id).raw(&b[..4])];
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// quhwa.c — Quhwa HS1527 doorbell
// ---------------------------------------------------------------------------
pub fn quhwa(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 5, 18) else {
        return Vec::new();
    };
    let b = row_bytes(row, 3);
    if b[0] == 0 && b[1] == 0 && b[2] == 0 {
        return Vec::new();
    }
    let inv = [!b[0], !b[1], !b[2]];
    if row.bits != 18 || (inv[1] & 0x03) != 0x03 || (inv[2] & 0xC0) != 0xC0 {
        return Vec::new();
    }
    let id = (u16::from(inv[0]) << 8) | u16::from(inv[1]);
    vec![make("Quhwa-Doorbell")
        .device(id.to_string())
        .raw(&inv)]
}

// ---------------------------------------------------------------------------
// hondaremote.c — Honda car key (FSK PWM, 385..394 bits)
// ---------------------------------------------------------------------------
pub fn hondaremote(bb: &BitBuffer) -> Vec<Decoded> {
    const COMMANDS: [&str; 3] = ["boot", "unlock", "lock"];
    for row in &bb.rows {
        if !(385..=394).contains(&row.bits) {
            continue;
        }
        let b = row_bytes(row, 47);
        if b[0] != 0xFF || b[38] != 0xFF {
            continue;
        }
        let code = match b[46].checked_sub(0xAA) {
            Some(n) if usize::from(n) < COMMANDS.len() => COMMANDS[n as usize],
            _ => "unknown",
        };
        let id = (u16::from(b[44]) << 8) | u16::from(b[45]);
        return vec![make("Honda-CarRemote")
            .device(id.to_string())
            .extra("code", code)
            .raw(&b)];
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// thermopro_tp11.c — ThermoPro TP-11
// ---------------------------------------------------------------------------
pub fn thermopro_tp11(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 32) else {
        return Vec::new();
    };
    if row.bits > 33 {
        return Vec::new();
    }
    let b = row_bytes(row, 4);
    if lfsr_digest8_reflect(&b[..3], 0x51, 0x04) != b[3] {
        return Vec::new();
    }
    if (b[..4].iter().all(|v| *v == 0x00)) || (b[..4].iter().all(|v| *v == 0xFF)) {
        return Vec::new();
    }
    let id = (u16::from(b[0]) << 4) | u16::from(b[1] >> 4);
    let raw = (u16::from(b[1] & 0x0F) << 8) | u16::from(b[2]);
    let temp = (f64::from(raw) - 200.0) * 0.1;
    vec![make("Thermopro-TP11")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// akhan_100F14.c — Akhan 100F14 RKE
// ---------------------------------------------------------------------------
pub fn akhan_100f14(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 25 {
        return Vec::new();
    }
    let b = row_bytes(row, 3);
    let inv = [!b[0], !b[1], !b[2]];
    let id = (u32::from(inv[0]) << 12) | (u32::from(inv[1]) << 4) | u32::from(inv[2] >> 4);
    let cmd = inv[2] & 0x0F;
    let cmd_str = match cmd {
        0x1 => "0x1 (Lock)",
        0x2 => "0x2 (Unlock)",
        0x4 => "0x4 (Mute)",
        0x8 => "0x8 (Alarm)",
        _ => return Vec::new(),
    };
    vec![make("Akhan-100F14")
        .device(format!("{id:#x}"))
        .extra("data", cmd_str)
        .raw(&inv)]
}

// ---------------------------------------------------------------------------
// ft004b.c — FT-004-B temperature sensor
// ---------------------------------------------------------------------------
pub fn ft004b(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 137 && row.bits != 138 {
        return Vec::new();
    }
    let mut msg = [0u8; 6];
    for (i, out) in msg.iter_mut().enumerate() {
        let a = get_byte(row, i * 8);
        let b = get_byte(row, i * 8 + 46);
        let c = get_byte(row, i * 8 + 46 * 2);
        *out = reverse8((a & b) | (b & c) | (a & c));
    }
    if msg[0] != 0xF4 {
        return Vec::new();
    }
    let raw = (u16::from(msg[4] & 0x07) << 8) | u16::from(msg[3]);
    let temp = f64::from(raw) * 0.05 - 40.0;
    vec![make("FT-004B")
        .reading(IsmQuantity::TempC, temp)
        .raw(&msg)]
}

// ---------------------------------------------------------------------------
// jasco.c — Jasco/GE Choice Alert security
// ---------------------------------------------------------------------------
pub fn jasco(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if !(80..=87).contains(&row.bits) {
        return Vec::new();
    }
    let Some(pos) = row.find_pattern(&[0xFC, 0x0C], 16) else {
        return Vec::new();
    };
    let start = pos + 16;
    if start + 64 > row.bits {
        return Vec::new();
    }
    let decoded = manchester_decode(row, start, 32);
    if decoded.bits < 32 {
        return Vec::new();
    }
    let b = row_bytes(&decoded, 4);
    if b[0] ^ b[1] ^ b[2] ^ b[3] != 0 {
        return Vec::new();
    }
    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let closed = (b[2] & 0xEF) == 0xEF;
    vec![make("Jasco-Security")
        .device(id.to_string())
        .extra("status", if closed { "closed" } else { "open" })
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// rftech.c — RF-tech / INFRA 217S34
// ---------------------------------------------------------------------------
pub fn rftech(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 24) else {
        return Vec::new();
    };
    if row.bits != 24 {
        return Vec::new();
    }
    let b = row_bytes(row, 3);
    let mut temp = f64::from(b[1] & 0x7F) + f64::from(b[2] & 0x0F) * 0.1;
    if b[1] & 0x80 != 0 {
        temp = -temp;
    }
    let battery = b[2] & 0x80 != 0;
    let button = (b[2] & 0x60) != 0;
    vec![make("RF-tech")
        .device(b[0].to_string())
        .reading(IsmQuantity::TempC, temp)
        .extra("battery", if battery { "ok" } else { "low" })
        .extra("button", if button { "pressed" } else { "released" })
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

    #[test]
    fn silvercrest_matches_the_button_table() {
        let bb = BitBuffer {
            rows: vec![BitRow::new(), row(&[0x7c, 0x26, 0x03, 0x01, 0x00], 33)],
        };
        let out = silvercrest(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("Silvercrest-Remote"));
        assert!(out[0].extra.iter().any(|(k, v)| k == "button" && v == "3"));
    }

    #[test]
    fn quhwa_inverts_and_extracts_the_id() {
        // After inversion: 12 33 c0, which satisfies the fixed tail bits.
        let bb = repeated(&[0xed, 0xcc, 0x3f], 18, 5);
        let out = quhwa(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "4659");
    }

    #[test]
    fn rftech_decodes_temperature_and_flags() {
        // 0x42 id, 23.9 C, battery good.
        let bb = repeated(&[0x42, 0x17, 0x89], 24, 3);
        let out = rftech(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "66");
        assert_eq!(out[0].readings[0].value, 23.9);
        assert!(out[0].extra.iter().any(|(k, v)| k == "battery" && v == "ok"));
    }

    #[test]
    fn thermopro_accepts_only_the_matching_lfsr_digest() {
        let payload = [0xdb, 0x41, 0x57];
        let digest = lfsr_digest8_reflect(&payload, 0x51, 0x04);
        let bb = repeated(&[payload[0], payload[1], payload[2], digest], 32, 2);
        assert_eq!(thermopro_tp11(&bb).len(), 1);
        let bad = repeated(&[payload[0], payload[1], payload[2], digest ^ 1], 32, 2);
        assert!(thermopro_tp11(&bad).is_empty());
    }

    fn manchester_chips(bytes: &[u8]) -> BitRow {
        let mut row = BitRow::new();
        for byte in bytes {
            for bit in (0..8).rev() {
                if (byte >> bit) & 1 != 0 {
                    row.push_bits(0b01, 2);
                } else {
                    row.push_bits(0b10, 2);
                }
            }
        }
        row
    }

    #[test]
    fn jasco_checks_the_xor_and_decodes_the_contact() {
        let payload = [0x12, 0x34, 0xef, 0xc9];
        let mut row = BitRow::new();
        row.push_bits(0xfc0c, 16);
        let chips = manchester_chips(&payload);
        for i in 0..chips.bits {
            row.push_bit(chips.get_bit(i));
        }
        let bb = BitBuffer { rows: vec![row] };
        let out = jasco(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "4660");
        assert!(out[0].extra.iter().any(|(k, v)| k == "status" && v == "closed"));
    }
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 185.0,
                ..OokSpec::pwm(264.0, 744.0, 5000.0, 12000.0)
            },
            silvercrest,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 360.0,
                ..OokSpec::pwm(456.0, 1448.0, 2000.0, 8000.0)
            },
            elro_db286a,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 375.0,
                ..OokSpec::pwm(500.0, 1500.0, 2500.0, 8000.0)
            },
            blyss,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 80.0,
                ..OokSpec::pwm(360.0, 1070.0, 1200.0, 6600.0)
            },
            quhwa,
        ),
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pwm(250.0, 500.0, 0.0, 2000.0)
            },
            hondaremote,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 375.0,
                ..OokSpec::ppm(500.0, 1500.0, 2000.0, 4000.0)
            },
            thermopro_tp11,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                ..OokSpec::pwm(316.0, 1020.0, 0.0, 1800.0)
            },
            akhan_100f14,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 900.0,
                ..OokSpec::ppm(1956.0, 3900.0, 4000.0, 4000.0)
            },
            ft004b,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 60.0,
                ..OokSpec::pcm(250.0, 0.0, 1800.0)
            },
            jasco,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 5000.0, 10000.0)
            },
            rftech,
        ),
    ]
}
