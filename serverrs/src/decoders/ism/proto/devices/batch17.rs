//! Batch 17 of the native rtl_433 device port.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

/// Bresser 3CH thermostat/hygro sensor, V0 wire format (OOK_PULSE_PPM).
pub fn bresser_3ch_v0(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 52) else {
        return Vec::new();
    };
    if row.bits != 52 {
        return Vec::new();
    }
    let b = row_bytes(row, 7);
    if (b[3] >> 4) != 0xF || (b[4] & 0x0F) != 0 || b[5] != 0 || (b[6] & 0xF0) != 0 {
        return Vec::new();
    }
    let id = b[0];
    let flags = b[1] >> 4;
    let channel = ((flags >> 3) & 1) | (((flags >> 2) & 1) << 1);
    let battery_low = flags & 1;
    let raw = (((u16::from(b[1] & 0x0F)) << 8) | u16::from(b[2])) as i16;
    let temp_c = f64::from(raw) * 0.1;
    let humidity = ((u16::from(b[3] & 0x0F)) << 4) | u16::from(b[4] >> 4);
    if id == 0x00 || id == 0xFF || channel == 0 || humidity > 100 {
        return Vec::new();
    }
    vec![make("Bresser-3CHv0")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![Protocol::ook(
        RTL433,
        OokSpec {
            tolerance_us: 300.0,
            ..OokSpec::ppm(990.0, 1980.0, 3000.0, 6000.0)
        },
        bresser_3ch_v0,
    )]
}
