//! Batch 8 of the native rtl_433 device port.
//!
//! These are the `visonic_powercode` … `waveman` decoders from the upstream
//! device list. Each function follows the corresponding `src/devices/*.c`
//! callback closely; the section comments name the upstream file. Disabled
//! upstream devices (`.disabled = 1`) are ported too, since the registry does
//! not model the flag.
//!
//! No device in this batch uses an unsupported modulation, so nothing is
//! skipped.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

/// The C decoders report boolean fields as `DATA_INT` 0/1.
fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

// ---------------------------------------------------------------------------
// visonic_powercode.c — Visonic Powercode (MCT-302)
// ---------------------------------------------------------------------------
pub fn visonic_powercode(bb: &BitBuffer) -> Vec<Decoded> {
    // 37 bits expected, 6 packet repetitions, accept 2.
    let Some(row) = repeated_row(bb, 2, 37) else {
        return Vec::new();
    };
    if row.bits != 37 {
        return Vec::new();
    }

    // Drop the leading start bit, keep the trailing LRC nibble.
    let msg = get_bytes(row, 1, 5);
    if msg.iter().all(|v| *v == 0) {
        return Vec::new();
    }

    let lrc = xor_bytes(&msg);
    if (lrc >> 4) ^ (lrc & 0x0f) != 0 {
        return Vec::new();
    }

    let id = format!("{:02x}{:02x}{:02x}", msg[0], msg[1], msg[2]);
    let d = msg[3];

    vec![make("Visonic-Powercode")
        .device(id)
        .extra("tamper", bool_int(d & 0x80 != 0))
        .extra("alarm", bool_int(d & 0x40 != 0))
        .extra("battery_ok", bool_int(d & 0x20 == 0))
        .extra("else", bool_int(d & 0x10 != 0))
        .extra("restore", bool_int(d & 0x08 != 0))
        .extra("supervised", bool_int(d & 0x04 != 0))
        .extra("spidernet", bool_int(d & 0x02 != 0))
        .extra("repeater", bool_int(d & 0x01 != 0))
        .extra("mic", "CHECKSUM")
        .raw(&msg)]
}

// ---------------------------------------------------------------------------
// wallarge_cltx001.c — WallarGe CLTX001 outdoor temperature sensor
// ---------------------------------------------------------------------------
pub fn wallarge_cltx001(bb: &BitBuffer) -> Vec<Decoded> {
    const BITS_PER_ROW: usize = 56;
    const BYTES_PER_ROW: usize = 7;
    const DATA_BYTES: usize = 5;

    for row in &bb.rows {
        if row.bits != BITS_PER_ROW {
            continue;
        }

        // The data is inverted relative to the slicer output.
        let mut b = row_bytes(row, BYTES_PER_ROW);
        for v in &mut b {
            *v = !*v;
        }

        let checksum = (add_bytes(&b[..DATA_BYTES]) & 0xff) as u8;
        if b[6] != checksum {
            continue;
        }

        // Parity byte: the low three bits are always zero, and bit N is set
        // when byte N has an even number of ones.
        let parity_byte = b[5];
        let mut parity_valid = parity_byte & 0x07 == 0;
        if parity_valid {
            for (byte_index, value) in b[..DATA_BYTES].iter().enumerate() {
                let expected = (parity_byte >> (7 - byte_index)) & 1;
                if parity8(*value) == expected {
                    parity_valid = false;
                    break;
                }
            }
        }
        if !parity_valid {
            continue;
        }

        let sensor_id = (u16::from(b[0]) << 8) | u16::from(b[1]);
        let battery_low = (b[3] & 0x80) >> 7;
        let test_mode = (b[3] & 0x40) >> 6;
        let channel = (b[3] & 0x30) >> 4;
        let temp_raw = (((u16::from(b[3] & 0x0f) << 12) | (u16::from(b[4]) << 4)) as i16) >> 4;

        return vec![make("WallarGe-CLTX001")
            .device(sensor_id.to_string())
            .extra("channel", (channel + 1).to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .reading(IsmQuantity::TempC, f64::from(temp_raw) * 0.1)
            .extra("test", test_mode.to_string())
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// watts_thermostat.c — Watts WFHT-RF thermostat
// ---------------------------------------------------------------------------
pub fn watts_thermostat(bb: &BitBuffer) -> Vec<Decoded> {
    const BITLEN: usize = 54;

    if bb.rows.len() != 1 {
        return Vec::new();
    }

    let mut row = bb.rows[0].clone();
    row.invert();

    if row.bits != BITLEN {
        return Vec::new();
    }

    // Fixed preamble right after the sync gap.
    if row.extract(0, 8)[0] != 0xa5 {
        return Vec::new();
    }

    let mut id_raw = row.extract(8, 16);
    reflect_bytes(&mut id_raw);
    let id = (u16::from(id_raw[1]) << 8) | u16::from(id_raw[0]);

    let mut flags = row.extract(24, 4);
    reflect_bytes(&mut flags);
    let pairing = flags[0] & 0x01;

    let mut temp_raw = row.extract(28, 9);
    reflect_bytes(&mut temp_raw);
    let temp = (u16::from(temp_raw[1]) << 8) | u16::from(temp_raw[0]);

    let mut setp_raw = row.extract(37, 9);
    reflect_bytes(&mut setp_raw);
    let setp = (u16::from(setp_raw[1]) << 8) | u16::from(setp_raw[0]);

    let chksum = (add_bytes(&id_raw)
        + add_bytes(&flags)
        + add_bytes(&temp_raw)
        + add_bytes(&setp_raw)) as u8;

    let mut chk = row.extract(46, 8);
    reflect_bytes(&mut chk);
    if chk[0] != chksum {
        return Vec::new();
    }

    if id == 0 && flags[0] == 0 && temp == 0 && setp == 0 && chk[0] == 0 {
        return Vec::new();
    }

    vec![make("Watts-WFHTRF")
        .device(id.to_string())
        .extra("pairing", pairing.to_string())
        .reading(IsmQuantity::TempC, f64::from(temp) * 0.1)
        .extra("setpoint_C", format!("{:.1}", f64::from(setp) * 0.1))
        .extra("flags", flags[0].to_string())
        .extra("mic", "CHECKSUM")
        .raw(&row.extract(0, BITLEN))]
}

// ---------------------------------------------------------------------------
// ws2032.c — WS2032 weather station
// ---------------------------------------------------------------------------
pub fn ws2032(bb: &BitBuffer) -> Vec<Decoded> {
    const BYTES: usize = 14;

    let Some(row) = repeated_row(bb, 2, BYTES * 8) else {
        return Vec::new();
    };

    let Some(offset) = row.find_pattern(&[0x0a], 8) else {
        return Vec::new();
    };
    if offset + BYTES * 8 > row.bits {
        return Vec::new();
    }

    // The row is inverted; invert just the extracted payload.
    let mut b = row.extract(offset, BYTES * 8);
    for v in &mut b {
        *v = !*v;
    }

    let sum = add_bytes(&b[..12]);
    if sum == 0 {
        return Vec::new();
    }
    if (sum & 0xff) as u8 != b[12] {
        return Vec::new();
    }
    if crc8(0x31, 0x00, &b) != 0 {
        return Vec::new();
    }

    let device_id = (u16::from(b[1]) << 8) | u16::from(b[2]);
    let flags = b[3] & 0xfe;
    let battery_low = b[3] & 0x01;
    let dir = f64::from(b[4] >> 4) * 22.5;
    let temp_sign = if b[4] & 0x08 != 0 { -1.0 } else { 1.0 };
    let temp_raw = (u16::from(b[4] & 0x07) << 8) | u16::from(b[5]);
    let temperature = temp_sign * f64::from(temp_raw) * 0.1;
    let humidity = b[6];
    let speed_ms = f64::from(b[7]) * 0.43;
    let gust_ms = f64::from(b[8]) * 0.43;
    let rain_raw = (u32::from(b[9]) << 16) | (u32::from(b[10]) << 8) | u32::from(b[11]);

    vec![make("WS2032")
        .device(format!("{device_id:04X}"))
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temperature)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .reading(IsmQuantity::WindDirDeg, dir)
        .reading(IsmQuantity::WindAvgMs, speed_ms)
        .reading(IsmQuantity::WindGustMs, gust_ms)
        .extra("wind_avg_km_h", format!("{:.1}", speed_ms * 3.6))
        .extra("wind_max_km_h", format!("{:.1}", gust_ms * 3.6))
        // Upstream reports the raw rain tip count; no scale is documented.
        .extra("rain", rain_raw.to_string())
        .extra("flags", format!("{flags:02x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// wt0124.c — WT0124 pool thermometer (upstream symbol `wt1024`)
// ---------------------------------------------------------------------------
pub fn wt0124(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.get(1) else {
        return Vec::new();
    };
    if row.bits != 49 {
        return Vec::new();
    }

    let b = row_bytes(row, 6);

    // Constant marker nibble.
    if b[0] >> 4 != 0x5 {
        return Vec::new();
    }

    if xor_bytes(&b[..4]) != b[4] {
        return Vec::new();
    }

    let mut sum = add_bytes(&b[..4]) as u16;
    sum += sum >> 8;
    sum += u16::from(b[4]);
    sum &= 0xff;
    if sum != u16::from(b[5]) {
        return Vec::new();
    }

    let sensor_rid = (u16::from(b[0] & 0x0f) << 4) | u16::from(b[1] & 0x0f);
    let temp_raw = i32::from((u16::from(b[1] & 0x0f) << 8) | u16::from(b[2]));
    let temp_c = (temp_raw - 0x990) as f64 * 0.1;
    let channel = (b[3] >> 4) & 0x03;

    vec![make("WT0124-Pool")
        .device(sensor_rid.to_string())
        .extra("channel", channel.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// x10_rf.c — X10 RF (non-security devices)
// ---------------------------------------------------------------------------
pub fn x10_rf(bb: &BitBuffer) -> Vec<Decoded> {
    const MASK: [u8; 4] = [0x0b, 0x0b, 0x07, 0x07];
    const VALUE: [u8; 4] = [0x00, 0x0b, 0x00, 0x07];

    let Some(row) = bb.rows.get(1) else {
        return Vec::new();
    };
    if row.bits != 32 {
        return Vec::new();
    }

    let b = row_bytes(row, 4);

    if (b[0] ^ b[1]) != 0xff || (b[2] ^ b[3]) != 0xff {
        return Vec::new();
    }
    for i in 0..4 {
        if (MASK[i] & b[i]) != VALUE[i] {
            return Vec::new();
        }
    }

    let code = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);

    let house_bits = [
        (b[0] & 0x80) >> 7,
        (b[0] & 0x40) >> 6,
        (b[0] & 0x20) >> 5,
        (b[0] & 0x10) >> 4,
    ];

    let house_code = ((!(house_bits[0] ^ house_bits[1]) & 1) << 3)
        | ((!house_bits[1] & 1) << 2)
        | (((house_bits[1] ^ house_bits[2]) & 1) << 1)
        | (house_bits[3] & 1);

    let mut device_code = ((b[0] & 0x04) << 1)
        | ((b[2] & 0x40) >> 4)
        | ((b[2] & 0x08) >> 2)
        | ((b[2] & 0x10) >> 4);
    device_code = device_code.wrapping_add(1);

    let house = char::from(b'A' + house_code);
    let state = b[2] & 0x20 == 0;

    let event = if b[2] & 0x80 != 0 {
        device_code = 0;
        match b[2] {
            0x98 => "DIM",
            0x88 => "BRI",
            0x90 => "ALL LTS ON",
            0x80 => "ALL OFF",
            _ => "UNKNOWN",
        }
    } else if state {
        "ON"
    } else {
        "OFF"
    };

    vec![make("X10-RF")
        .device(device_code.to_string())
        .extra("channel", house.to_string())
        .extra("state", event)
        .extra("data", format!("{code:08x}"))
        .extra("mic", "PARITY")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// x10_sec.c — X10 Security sensor
// ---------------------------------------------------------------------------
pub fn x10_sec(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 2 {
        return Vec::new();
    }
    let row = &bb.rows[1];
    if row.bits < 41 {
        return Vec::new();
    }

    let b = row_bytes(row, 6);

    if (b[0] ^ b[1]) != 0x0f || (b[2] ^ b[3]) != 0xff {
        return Vec::new();
    }

    // Even parity over the whole frame, folded down to one bit.
    let mut parity = b[0] ^ b[1] ^ b[2] ^ b[3] ^ b[4] ^ (b[5] & 0x80);
    parity = (parity >> 4) ^ (parity & 0x0f);
    parity = (parity >> 2) ^ (parity & 0x03);
    parity = (parity >> 1) ^ (parity & 0x01);
    if parity != 0 {
        return Vec::new();
    }

    let battery_low = b[2] & 0x01;
    let mut delay = 0u8;
    let mut tamper = 0u8;

    let event = match b[2] & 0xfe {
        0x00 | 0x04 | 0x40 | 0x44 => {
            delay = u8::from(b[2] & 0x04 == 0);
            tamper = (b[2] & 0x40) >> 6;
            "DOOR/WINDOW OPEN"
        }
        0x80 | 0x84 | 0xc0 | 0xc4 => {
            delay = u8::from(b[2] & 0x04 == 0);
            tamper = (b[2] & 0x40) >> 6;
            "DOOR/WINDOW CLOSED"
        }
        0x06 => "KEY-FOB ARM",
        0x0c | 0x4c => {
            tamper = (b[2] & 0x40) >> 6;
            "MOTION TRIPPED"
        }
        0x26 => "KR18 PANIC",
        0x42 => "KEY-FOB LIGHTS A ON",
        0x46 => "KEY-FOB LIGHTS B ON",
        0x82 => "SH624 SEC-REMOTE DISARM",
        0x86 => "KEY-FOB DISARM",
        0x88 => "KR15 PANIC",
        0x8c | 0xcc => {
            tamper = (b[2] & 0x40) >> 6;
            "MOTION READY"
        }
        0x98 => "KR15 PANIC-3SECOND",
        0xc2 => "KEY-FOB LIGHTS A OFF",
        0xc6 => "KEY-FOB LIGHTS B OFF",
        _ => "UNKNOWN",
    };

    let id = format!("{:02x}{:02x}", b[0], b[4]);
    let code = format!("{:02x}", b[2]);

    vec![make("X10-Security")
        .device(id)
        .extra("code", code)
        .extra("event", event)
        .extra("delay", delay.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .extra("tamper", tamper.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// yale_hsa.c — Yale HSA (Home Security Alarm), YES-Alarmkit
// ---------------------------------------------------------------------------
pub fn yale_hsa(bb: &BitBuffer) -> Vec<Decoded> {
    let n = bb.rows.len();
    if n < 6 {
        return Vec::new();
    }

    let mut row = 0usize;
    while row < n {
        let mut msg = [0u8; 6];
        let mut ok = false;

        let mut i = 0usize;
        while i < 6 {
            if row >= n {
                break;
            }
            let r = &bb.rows[row];
            if r.bits != 13 {
                break;
            }
            let b0 = get_byte(r, 0);
            if (b0 & 0xf0) != 0x50 {
                break;
            }
            let eom = b0 & 0x08 != 0;
            if (i < 5 && eom) || (i == 5 && !eom) {
                break;
            }
            msg[i] = get_byte(r, 5);
            if i == 5 {
                ok = true;
            }
            i += 1;
            row += 1;
        }

        if !ok {
            // Skip ahead to the end-of-message row.
            while row < n {
                if get_byte(&bb.rows[row], 0) & 0x08 != 0 {
                    break;
                }
                row += 1;
            }
            row += 1;
            continue;
        }

        if add_bytes(&msg) & 0xff != 0 {
            row += 1;
            continue;
        }

        let id = (u16::from(msg[0]) << 8) | u16::from(msg[1]);
        let stype = msg[2];
        let state = msg[3];
        let event = msg[4];

        return vec![make("Yale-HSA")
            .device(format!("{id:04x}"))
            .extra("stype", format!("{stype:02x}"))
            .extra("state", format!("{state:02x}"))
            .extra("event", format!("{event:02x}"))
            .extra("mic", "CHECKSUM")
            .raw(&msg)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// hollarm.c — Hollarm alarm system remotes (disabled upstream)
// ---------------------------------------------------------------------------
pub fn hollarm(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        if row.bits != 41 && row.bits != 42 {
            continue;
        }
        let b = row_bytes(row, 6);

        // Trailing zero bits.
        if b[5] & 0x80 != 0 {
            continue;
        }
        if (add_bytes(&b[..4]) & 0xff) as u8 != b[4] {
            continue;
        }
        if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
            continue;
        }

        let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let button = b[3] & 0x0f;

        return vec![make("Hollarm-Remote")
            .device(format!("{id:06x}"))
            .extra("button", format!("{button:x}"))
            .extra("mic", "CHECKSUM")
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// ido.c — iDo 117/111 gate remotes (disabled upstream)
// ---------------------------------------------------------------------------
pub fn ido(bb: &BitBuffer) -> Vec<Decoded> {
    // The protocol is inverted relative to the slicer output.
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }

    // First 48-bit row whose first three bytes repeat in a later 48-bit row.
    let mut found = None;
    for i in 0..rows.len() {
        if rows[i].bits != 48 {
            continue;
        }
        let ri = row_bytes(&rows[i], 3);
        for row in rows.iter().skip(i + 1) {
            if row.bits == 48 && row_bytes(row, 3) == ri {
                found = Some(i);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let Some(i) = found else {
        return Vec::new();
    };

    let b = row_bytes(&rows[i], 6);
    let fix = (u32::from(reverse8(b[2])) << 16)
        | (u32::from(reverse8(b[1])) << 8)
        | u32::from(reverse8(b[0]));
    let hop = (u32::from(reverse8(b[5])) << 16)
        | (u32::from(reverse8(b[4])) << 8)
        | u32::from(reverse8(b[3]));

    if fix == 0 || fix == 0x00ff_ffff {
        return Vec::new();
    }

    let serial = fix & 0x000f_ffff;
    let button = fix >> 20;

    vec![make("iDo-Remote")
        .device(format!("{serial:05X}"))
        .extra("button", button.to_string())
        .extra("encrypted", format!("{hop:06X}"))
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// mebus.c — Mebus 433 (disabled upstream)
// ---------------------------------------------------------------------------
pub fn mebus433(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 13 {
        return Vec::new();
    }

    let b1 = row_bytes(&bb.rows[1], 5);
    let b0_0 = get_byte(&bb.rows[0], 0);
    let b5_3 = get_byte(&bb.rows[5], 3);
    let b12_4 = get_byte(&bb.rows[12], 4);

    if b0_0 != 0
        || b1[4] == 0
        || (b1[0] & 0x60) == 0
        || b1[3] != b5_3
        || b1[4] != b12_4
    {
        return Vec::new();
    }

    let address = b1[0] & 0x1f;
    let channel = ((b1[1] & 0x30) >> 4) + 1;
    let unknown1 = (b1[1] & 0x40) >> 6;
    let battery = b1[1] & 0x80;

    // Upper 4 bits live in the top nibble of byte 1, the rest in byte 2.
    let temp = (((u16::from(b1[1]) << 12) | (u16::from(b1[2]) << 4)) as i16) >> 4;
    let humidity = (b1[3] << 4) | (b1[4] >> 4);
    let unknown2 = (b1[3] & 0xf0) >> 4;

    vec![make("Mebus-433")
        .device(address.to_string())
        .extra("channel", channel.to_string())
        .extra("battery_ok", bool_int(battery != 0))
        .extra("unknown1", unknown1.to_string())
        .extra("unknown2", unknown2.to_string())
        .reading(IsmQuantity::TempC, f64::from(temp) * 0.1)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .raw(&b1)]
}

// ---------------------------------------------------------------------------
// waveman.c — Waveman switch transmitter (PT2260/PT2262)
// ---------------------------------------------------------------------------
pub fn waveman(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 25 {
        return Vec::new();
    }

    let b = row_bytes(row, 4);

    // Known false positive from Brennenstuhl RCS 2044SN.
    if b[0] == 0xff && b[1] == 0xff && b[2] == 0xff {
        return Vec::new();
    }
    if (b[0] & 0xaa) != 0xaa || (b[1] & 0xaa) != 0xaa || (b[2] & 0xaa) != 0xaa {
        return Vec::new();
    }

    let mut nb = [0u8; 3];
    for i in 0..3 {
        nb[i] = (if b[i] & 0x40 != 0 { 0x00 } else { 0x01 })
            | (if b[i] & 0x10 != 0 { 0x00 } else { 0x02 })
            | (if b[i] & 0x04 != 0 { 0x00 } else { 0x04 })
            | (if b[i] & 0x01 != 0 { 0x00 } else { 0x08 });
    }

    // Only ON (0xe) and OFF (0x6) are plausible state nibbles.
    if nb[2] != 0x0e && nb[2] != 0x06 {
        return Vec::new();
    }

    let id = char::from(b'A' + nb[0]);
    let channel = (nb[1] >> 2) + 1;
    let button = (nb[1] & 0x03) + 1;

    vec![make("Waveman-Switch")
        .device(id.to_string())
        .extra("channel", channel.to_string())
        .extra("button", button.to_string())
        .extra("state", if nb[2] == 0x0e { "ON" } else { "OFF" })
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // visonic_powercode.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                ..OokSpec::pwm(400.0, 800.0, 900.0, 5000.0)
            },
            visonic_powercode,
        ),
        // wallarge_cltx001.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 75.0,
                ..OokSpec::pwm(250.0, 500.0, 650.0, 1250.0)
            },
            wallarge_cltx001,
        ),
        // watts_thermostat.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 150.0,
                sync_us: 6000.0,
                ..OokSpec::pwm(260.0, 600.0, 0.0, 900.0)
            },
            watts_thermostat,
        ),
        // ws2032.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::pwm(500.0, 1000.0, 750.0, 4000.0)
            },
            ws2032,
        ),
        // wt0124.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 462.5,
                sync_us: 10000.0,
                ..OokSpec::pwm(680.0, 1850.0, 4000.0, 30000.0)
            },
            wt0124,
        ),
        // x10_rf.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 421.75,
                ..OokSpec::ppm(562.0, 1687.0, 2200.0, 6000.0)
            },
            x10_rf,
        ),
        // x10_sec.c: OOK_PULSE_PPM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 421.75,
                ..OokSpec::ppm(562.0, 1687.0, 2200.0, 6000.0)
            },
            x10_sec,
        ),
        // yale_hsa.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 365.0,
                sync_us: 5380.0,
                ..OokSpec::pwm(850.0, 1460.0, 0.0, 1500.0)
            },
            yale_hsa,
        ),
        // hollarm.c: OOK_PULSE_PPM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(1000.0, 1600.0, 2000.0, 5000.0)
            },
            hollarm,
        ),
        // ido.c: OOK_PULSE_PPM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 300.0,
                ..OokSpec::ppm(450.0, 1450.0, 3000.0, 10000.0)
            },
            ido,
        ),
        // mebus.c: OOK_PULSE_PPM (disabled upstream)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 400.0,
                ..OokSpec::ppm(800.0, 1600.0, 2400.0, 6000.0)
            },
            mebus433,
        ),
        // waveman.c: OOK_PULSE_PWM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 200.0,
                ..OokSpec::pwm(357.0, 1064.0, 1400.0, 12000.0)
            },
            waveman,
        ),
    ]
}
