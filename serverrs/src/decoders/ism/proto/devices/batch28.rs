//! Batch 28 of the native rtl_433 device port: Landis & Gyr Gridstream
//! power meters, 9.6/19.2/38.4 kbit/s.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
use crate::decoders::ism::types::IsmProtocol;

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

const CRC_INIT: [(u16, &str, &str); 16] = [
    (0xE623, "Kansas City MO", "Evergy-Missouri West"),
    (0x5FD6, "Dallas TX", "Oncor"),
    (0xD553, "Austin TX", "Austin Energy"),
    (0x45F8, "Dallas TX", "CoServ"),
    (0x62C1, "Quebec CAN", "Hydro-Quebec"),
    (0x23D1, "Seattle WA", "Seattle City Light"),
    (0x2C22, "Santa Barbara CA", "Southern California Edison"),
    (0x142A, "Washington", "Puget Sound Energy"),
    (0x47F7, "Pennsylvania", "PPL Electric"),
    (0x22C6, "Long Island NY", "PSEG Long Island"),
    (0x8819, "Alameda CA", "Alameda Municipal Power"),
    (0x4E2D, "Milwaukee WI", "We Energies"),
    (0x1D65, "Phoenix AZ", "APS"),
    (0xB9A9, "Mattoon IL", "Coles-Moultrie Electric Co-op"),
    (0xD1FF, "Newark NJ", "PSEG New Jersey"),
    (0xBA1F, "Burleson TX", "United Cooperative Services"),
];

fn checksum(fulllength: usize, length: u16, bits: &[u8], adjust: i32) -> Option<usize> {
    if (fulllength as i32 - 4 + adjust) < length as i32 {
        return None;
    }
    let a = adjust as isize;
    let at = |i: usize| bits[(i as isize + a) as usize];
    let crc = (u16::from(at(2 + length as usize)) << 8) | u16::from(at(3 + length as usize));
    let start = (4i32 + adjust) as usize;
    let n = (length as i32 - 2).max(0) as usize;
    for (idx, (init, _, _)) in CRC_INIT.iter().enumerate() {
        if crc16(0x1021, *init, &bits[start..start + n]) == crc {
            return Some(idx);
        }
    }
    None
}

/// Landis & Gyr Gridstream power meter (FSK_PULSE_PCM).
pub fn gridstream(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let v4 = [0xAA, 0xAA, 0x00, 0x5F, 0xF0];
    let v5 = [0xAA, 0xAA, 0x00, 0x7F, 0xF8];
    let (offset, version) = if let Some(pos) = row.find_pattern(&v4, 36) {
        (pos + 36, 4)
    } else if let Some(pos) = row.find_pattern(&v5, 37) {
        (pos + 37, 5)
    } else {
        return Vec::new();
    };
    if offset >= row.bits {
        return Vec::new();
    }
    let mut b = [0u8; 256];
    let n = uart_8n1(row, offset, (row.bits - offset).min(b.len() * 10), &mut b);
    if n < 5 {
        return Vec::new();
    }
    if b[0] != 0x2A {
        return Vec::new();
    }
    let subtype = b[1];
    let (stream_len, adjust) = if subtype == 0xD2 {
        (u16::from(b[2]), -1i32)
    } else {
        ((u16::from(b[2]) << 8) | u16::from(b[3]), 0i32)
    };
    let ci = b[(4i32 + adjust) as usize];
    if subtype == 0xD2 && ci == 0x52 {
        return vec![make("LandisGyr-GS")
            .extra("subtype", subtype.to_string())
            .extra("protoversion", version.to_string())
            .extra("ci", ci.to_string())
            .extra("encrypted", "1")
            .raw(&b[..n])];
    }
    let Some(crcidx) = checksum(n, stream_len, &b, adjust) else {
        return Vec::new();
    };
    let (network, location, provider) = {
        let (v, l, p) = CRC_INIT[crcidx];
        (format!("{v:04x}"), l, p)
    };
    let mut d = make("LandisGyr-GS")
        .extra("networkID", network)
        .extra("location", location)
        .extra("provider", provider)
        .extra("subtype", subtype.to_string())
        .extra("protoversion", version.to_string())
        .extra("ci", ci.to_string())
        .extra("mic", "CRC")
        .raw(&b[..n]);
    if subtype == 0x55 {
        let dest = format!("{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}", b[5], b[6], b[7], b[8], b[9], b[10]);
        let srcwan = format!(
            "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[11], b[12], b[13], b[14], b[15], b[16]
        );
        let src = format!("{:02x}{:02x}{:02x}{:02x}", b[24], b[25], b[26], b[27]);
        let uptime = (u32::from(b[18]) << 24)
            | (u32::from(b[19]) << 16)
            | (u32::from(b[20]) << 8)
            | u32::from(b[21]);
        d = d
            .extra("id", src)
            .extra("wanaddress", srcwan)
            .extra("destaddress", dest)
            .extra("uptime", uptime.to_string());
    } else if subtype == 0xD5 {
        let dest = format!("{:02x}{:02x}{:02x}{:02x}", b[5], b[6], b[7], b[8]);
        let src = format!("{:02x}{:02x}{:02x}{:02x}", b[9], b[10], b[11], b[12]);
        d = d.extra("id", src).extra("destaddress", dest);
        if stream_len == 0x47 {
            let clock = (u32::from(b[14]) << 24)
                | (u32::from(b[15]) << 16)
                | (u32::from(b[16]) << 8)
                | u32::from(b[17]);
            let uptime = (u32::from(b[22]) << 24)
                | (u32::from(b[23]) << 16)
                | (u32::from(b[24]) << 8)
                | u32::from(b[25]);
            let srcwan = format!(
                "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                b[30], b[31], b[32], b[33], b[34], b[35]
            );
            d = d
                .extra("timestamp", clock.to_string())
                .extra("uptime", uptime.to_string())
                .extra("wanaddress", srcwan);
        }
    } else if subtype == 0xD2 {
        // Encrypted or short control frame: no address parsing.
    }
    vec![d]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 26.0,
                ..OokSpec::pcm(104.0, 0.0, 20000.0)
            },
            gridstream,
        ),
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 20000.0)
            },
            gridstream,
        ),
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 6.0,
                ..OokSpec::pcm(22.0, 0.0, 20000.0)
            },
            gridstream,
        ),
    ]
}
