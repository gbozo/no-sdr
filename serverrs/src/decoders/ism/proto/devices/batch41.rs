//! Batch 41 of the native rtl_433 device port: Biltema rain gauge.
//!
//! Added after the upstream device list gained `bt_rain`.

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

/// Biltema rain gauge (OOK_PULSE_PPM).
pub fn bt_rain(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 4, 36) else {
        return Vec::new();
    };
    if row.bits != 36 && row.bits != 37 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[..4].iter().all(|v| *v == 0xFF) {
        return Vec::new();
    }
    let id = b[0];
    let battery = b[1] >> 7;
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let button = (b[1] & 0x08) >> 3;
    let raw = (((u16::from(b[1] & 0x07)) << 13) | (u16::from(b[2]) << 5)) as i16;
    let temp_c = f64::from(raw >> 5) * 0.1;
    let mut rain = i32::from((b[1] & 0x07) << 4) | i32::from(b[3]);
    let rest = rain % 25;
    if rest % 2 != 0 {
        rain += (rest / 2) * 2048;
    } else {
        rain += ((rest + 1) / 2) * 2048 + 12 * 2048;
    }
    vec![make("Biltema-Rain")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery == 0))
        .extra("transmit", if button != 0 { "MANUAL" } else { "AUTO" })
        .reading(IsmQuantity::TempC, temp_c)
        .extra("rain_rate_mm_h", format!("{:.2}", f64::from(rain) * 0.052))
        .extra("button", button.to_string())
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![Protocol::ook(
        RTL433,
        OokSpec {
            tolerance_us: 485.0,
            ..OokSpec::ppm(1940.0, 3900.0, 4100.0, 8800.0)
        },
        bt_rain,
    )]
}
