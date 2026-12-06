//! Batch 22 of the native rtl_433 device port: car remotes and a garage
//! remote, plus the Chuango security remote.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
use crate::decoders::ism::types::IsmProtocol;

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

const ASTRO_BUTTONS: [(&str, &[u8]); 7] = [
    ("Lock", &[0x2B, 0x03, 0x27, 0x0F, 0x35, 0x37]),
    ("Panic", &[0x1F, 0x35, 0x0D, 0x25, 0x15, 0x2D]),
    ("Start", &[0x13, 0x37, 0x2D, 0x33, 0x3D, 0x3B]),
    ("Stop", &[0x2F, 0x0D, 0x33, 0x03, 0x1D, 0x17]),
    ("Trunk", &[0x23, 0x25, 0x3D, 0x1D, 0x27, 0x07]),
    ("Unlock", &[0x0B, 0x15, 0x3B, 0x17, 0x07, 0x0F]),
    ("Multiple", &[0x3F]),
];

fn button_names(button: u8, map: &[(&str, &[u8])]) -> String {
    let mut names = Vec::new();
    for (name, vals) in map {
        if vals.contains(&button) {
            names.push(*name);
        }
    }
    if names.is_empty() {
        "?".to_string()
    } else {
        names.join("; ")
    }
}

/// Astrostart 2000 car remote (OOK_PULSE_PPM).
pub fn astrostart_2000(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 || bb.rows[0].bits != 52 {
        return Vec::new();
    }
    let b = row_bytes(&bb.rows[0], 7);
    if b[0] != (!b[1] & 0xFF) {
        return Vec::new();
    }
    let mut expected = 0u8;
    for byte in &b[2..6] {
        expected = (expected + (byte >> 4)) & 0x0F;
        expected = (expected + *byte) & 0x0F;
    }
    if b[6] >> 4 != expected {
        return Vec::new();
    }
    let id = (u32::from(b[2]) << 24)
        | (u32::from(b[3]) << 16)
        | (u32::from(b[4]) << 8)
        | u32::from(b[5]);
    let button = b[0];
    vec![make("Astrostart-2000")
        .device(format!("{id:08X}"))
        .extra("button_code", button.to_string())
        .extra("button_str", button_names(button, &ASTRO_BUTTONS))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// Audiovox PRO-OE3B car remote (OOK_PULSE_PWM).
pub fn audiovox_pro_oe3b(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 || bb.rows[0].bits != 25 {
        return Vec::new();
    }
    let b = row_bytes(&bb.rows[0], 4);
    if b[2] & 0xAA != 0 || b[2] == 0x55 {
        return Vec::new();
    }
    let mut row = bb.rows[0].clone();
    row.invert();
    let b = row_bytes(&row, 4);
    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    if id == 0 || id == 0xFFFF {
        return Vec::new();
    }
    let names = ["Lock", "Unlock", "Option", "Trunk"];
    let mut text = Vec::new();
    let mut mask = 0x01u8;
    for name in names {
        if b[2] & mask != 0 {
            text.push(name);
        }
        mask <<= 2;
    }
    if text.is_empty() {
        return Vec::new();
    }
    vec![make("Audiovox-PROOE3B")
        .device(format!("{id:04X}"))
        .extra("button_str", text.join("; "))
        .raw(&b)]
}

/// Chrysler car remote (OOK_PULSE_PWM, inverted).
pub fn chrysler_car_remote(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for source in &bb.rows {
        if source.bits < 48 {
            continue;
        }
        let offset = if source.bits >= 49 { 49 } else { 48 };
        let mut row = source.clone();
        row.invert();
        let mut b = get_bytes(&row, source.bits - offset, 6);
        reflect_bytes(&mut b);
        let sum = add_bytes(&b[..5]);
        if (sum & 0xFF) as u8 != b[5] || sum == 0 || sum == 0xFF * 5 {
            continue;
        }
        let id = (u32::from(b[0]) << 24)
            | (u32::from(b[1]) << 16)
            | (u32::from(b[2]) << 8)
            | u32::from(b[3]);
        let button = b[4] >> 4;
        let multi_press = b[4] & 0x04 != 0;
        let names = ["Unlock", "Lock", "Panic"];
        let mut text = Vec::new();
        for (i, name) in names.iter().enumerate() {
            if button & (1 << i) != 0 {
                text.push(*name);
            }
        }
        if text.is_empty()
            || (text.len() > 1 && !multi_press)
            || (text.len() == 1 && multi_press)
        {
            continue;
        }
        out.push(
            make("Chrysler-CarRemote")
                .device(format!("{id:08X}"))
                .extra("button_code", button.to_string())
                .extra("button_str", text.join("; "))
                .extra("mic", "CHECKSUM")
                .raw(&b),
        );
    }
    out
}

const COMPUSTAR_BUTTONS: [(&str, &[u8]); 6] = [
    (
        "Lock",
        &[
            0x03, 0x05, 0x09, 0x0B, 0x0D, 0x0F, 0x1F, 0x17, 0x13, 0x15, 0x19, 0x1B, 0x1D,
        ],
    ),
    ("Panic", &[0x18]),
    (
        "Start",
        &[
            0x09, 0x0A, 0x0C, 0x0B, 0x0E, 0x0D, 0x04, 0x1F, 0x08, 0x19, 0x1A, 0x1C, 0x1B,
            0x1E, 0x1D, 0x12,
        ],
    ),
    (
        "Trunk",
        &[
            0x05, 0x06, 0x0C, 0x0E, 0x0D, 0x1F, 0x17, 0x02, 0x15, 0x16, 0x1C, 0x1E, 0x1D,
            0x08, 0x14,
        ],
    ),
    (
        "Unlock",
        &[
            0x03, 0x06, 0x0A, 0x0B, 0x0E, 0x1F, 0x07, 0x17, 0x13, 0x16, 0x1A, 0x1B, 0x1E,
        ],
    ),
    (
        "Long Press",
        &[
            0x23, 0x31, 0x13, 0x16, 0x17, 0x1A, 0x1B, 0x1E, 0x15, 0x16, 0x1C, 0x1E, 0x1D,
            0x08, 0x14, 0x08, 0x19, 0x1A, 0x1C, 0x1B, 0x1E, 0x1D, 0x12, 0x13, 0x15, 0x19,
            0x1B, 0x1D,
        ],
    ),
];

/// Compustar 1WG3R car remote (OOK_PULSE_PWM).
pub fn compustar_1wg3r(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    let mut previous: Option<&crate::decoders::ism::bitbuffer::BitRow> = None;
    for row in &bb.rows {
        let b = row_bytes(row, 5);
        if row.bits == 5 && b[0] & 0xF8 == 0xF8 {
            previous = None;
            continue;
        }
        if row.bits < 35 {
            continue;
        }
        if b[2] & 0xE0 != 0xE0 || b[4] & 1 != 0 {
            continue;
        }
        if (b[0] == 0xFF && b[1] == 0xFF) || (b[0] == 0 && b[1] == 0) {
            continue;
        }
        let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
        let button_inverse = (b[2] << 3) | (b[3] >> 5);
        let button = (b[3] << 3) | (b[4] >> 5);
        if (!button_inverse) != button {
            continue;
        }
        let mut text = button_names(button & 0x7F, &COMPUSTAR_BUTTONS);
        if button & 0x80 != 0 {
            if text != "?" {
                text.push_str("; ");
            }
            text.push_str("Secondary Mode");
        }
        if let Some(prev) = previous {
            if get_bits(prev, 0, 35) == get_bits(row, 0, 35) {
                continue;
            }
        }
        previous = Some(row);
        out.push(
            make("Compustar-1WG3R")
                .device(format!("{id:04X}"))
                .extra("button_code", button.to_string())
                .extra("button_str", text)
                .extra("mic", "CHECKSUM")
                .raw(&b),
        );
    }
    out
}

/// GM ABO1502T car remote (OOK_PULSE_PPM).
pub fn gm_car_remote(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 113 {
        return Vec::new();
    }
    let offset = row.bits - 113;
    let b = get_bytes(row, offset, 14);
    if b[0] != 0xFF {
        return Vec::new();
    }
    let button_checksum = add_nibbles(&b[2..3]);
    if button_checksum == 0 || (button_checksum & 0x0F) != 0 {
        return Vec::new();
    }
    let full_checksum = add_bytes(&b[1..14]);
    if full_checksum == 0 || (full_checksum & 0xFF) != 0 {
        return Vec::new();
    }
    let button = b[2] & 0x07;
    let id = (u32::from(b[3]) << 24)
        | (u32::from(b[4]) << 16)
        | (u32::from(b[5]) << 8)
        | u32::from(b[6]);
    let sequence = (u32::from(b[7]) << 16) | (u32::from(b[8]) << 8) | u32::from(b[9]);
    let encrypted = (u32::from(b[10]) << 16) | (u32::from(b[11]) << 8) | u32::from(b[12]);
    let button_str = match button {
        1 => "Unlock",
        2 => "Lock",
        3 => "Trunk",
        4 => "Panic",
        _ => "?",
    };
    vec![make("GM-ABO1502T")
        .device(format!("{:02X}{id:08X}", b[1]))
        .extra("encrypted", format!("{encrypted:06X}"))
        .extra("button_code", button.to_string())
        .extra("button_str", button_str)
        .extra("sequence", sequence.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

/// Dickert MAHS433-01 garage remote (OOK_PULSE_PWM).
pub fn dickert_pwm(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 || bb.rows[0].bits != 37 {
        return Vec::new();
    }
    let b = get_bytes(&bb.rows[0], 1, 5);
    let trinary = ['-', '0', '?', '+'];
    let mut dip = String::new();
    let mut fac = String::new();
    for field in 0..18 {
        let byte_idx = field / 4;
        let nib = 3 - (field % 4);
        let val = (b[byte_idx] >> (2 * nib)) & 0x3;
        if field < 10 {
            dip.push(trinary[val as usize]);
        } else {
            fac.push(trinary[val as usize]);
        }
    }
    let id = (u32::from(b[0]) << 12) | (u32::from(b[1]) << 4) | u32::from(b[2] >> 4);
    vec![make("Dickert-MAHS433")
        .device(id.to_string())
        .extra("dipswitch", dip)
        .extra("facswitch", fac)
        .raw(&b)]
}

const CHUANGO_CMDS: [&str; 16] = [
    "Test",
    "Disarm",
    "Alarm",
    "Tamper",
    "Home Mode",
    "On",
    "Home Mode Zone",
    "Normal Zone",
    "Arm",
    "?",
    "Single Delay Zone",
    "24H Zone",
    "Closing",
    "Low Battery",
    "?",
    "?",
];

/// Chuango security remote (OOK_PULSE_PWM, inverted).
pub fn chuango(bb: &BitBuffer) -> Vec<Decoded> {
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
    if b[3] & 0x80 == 0 || (b[0] == 0 && b[1] == 0 && b[2] & 0xF0 == 0) {
        return Vec::new();
    }
    let id = (u32::from(b[0]) << 12) | (u32::from(b[1]) << 4) | u32::from(b[2] >> 4);
    let cmd = b[2] & 0x0F;
    vec![make("Chuango-Security")
        .device(id.to_string())
        .extra("cmd", CHUANGO_CMDS[cmd as usize])
        .extra("cmd_id", cmd.to_string())
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 80.0,
                ..OokSpec::ppm(326.0, 526.0, 541.0, 541.0)
            },
            astrostart_2000,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 1368.0,
                tolerance_us: 224.0,
                ..OokSpec::pwm(445.0, 895.0, 1790.0, 1790.0)
            },
            audiovox_pro_oe3b,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 7350.0,
                tolerance_us: 100.0,
                ..OokSpec::pwm(350.0, 700.0, 4200.0, 17500.0)
            },
            chrysler_car_remote,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 1448.0,
                tolerance_us: 269.0,
                ..OokSpec::pwm(708.0, 1076.0, 0.0, 1532.0)
            },
            compustar_1wg3r,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::ppm(300.0, 500.0, 0.0, 20000.0)
            },
            gm_car_remote,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                ..OokSpec::pwm(362.0, 770.0, 1064.0, 12000.0)
            },
            dickert_pwm,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 160.0,
                ..OokSpec::pwm(568.0, 1704.0, 1800.0, 1800.0)
            },
            chuango,
        ),
    ]
}
