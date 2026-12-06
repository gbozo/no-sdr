//! Batch 10 of the native rtl_433 device port: TPMS sensors.
//!
//! These are the `tpms_*` automotive tyre-pressure decoders from the upstream
//! device list. All twelve are `FSK_PULSE_PCM`; the Manchester / differential
//! Manchester line coding is applied in the callback, exactly as upstream does.
//! Each function follows the corresponding `src/devices/tpms_*.c` callback
//! closely and the section comments name the upstream file.
//!
//! `SKIPPED: none` — every device in this batch uses a modulation the native
//! slicer supports.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

const PSI_TO_KPA: f64 = 6.894_757;

/// The C decoders report boolean fields as `DATA_INT` 0/1.
fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

/// `bitbuffer_search` restricted to one row, starting at `start`.
fn find_from(row: &BitRow, start: usize, pattern: &[u8], pattern_bits: usize) -> Option<usize> {
    if pattern_bits == 0 || row.bits < pattern_bits {
        return None;
    }
    let last = row.bits - pattern_bits;
    let mut at = start;
    while at <= last {
        if row.pattern_at(pattern, pattern_bits, at) {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// rtl_433's `bitbuffer_differential_manchester_decode`.
///
/// Returns the decoded bits and the position `ipos` the C routine returns; the
/// Toyota and Kia callbacks use that position as a length check.
fn differential_manchester(row: &BitRow, start: usize, max_bits: usize) -> (BitRow, usize) {
    let mut out = BitRow::new();
    let len = if max_bits > 0 && row.bits > start + max_bits * 2 {
        start + max_bits * 2
    } else {
        row.bits
    };
    let mut ipos = start;
    let mut bit2 = 0u8;

    // The first long pulse determines the clock; skip a short pulse if needed.
    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        bit2 = row.get_bit(ipos);
        ipos += 1;
        let bit3 = row.get_bit(ipos);
        if bit1 != bit2 {
            if bit2 != bit3 {
                out.push_bit(0);
            } else {
                bit2 = bit1;
                ipos -= 1;
                break;
            }
        } else {
            bit2 = 1 - bit1;
            ipos -= 2;
            break;
        }
    }

    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        if bit1 == bit2 {
            break; // clock missing, abort
        }
        bit2 = row.get_bit(ipos);
        ipos += 1;
        out.push_bit(if bit1 == bit2 { 1 } else { 0 });
    }

    (out, ipos)
}

fn hex_str(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

// ---------------------------------------------------------------------------
// tpms_abarth124.c — VDO TG1C (Abarth 124 Spider) and Shenzhen EGQ Q85
// ---------------------------------------------------------------------------
pub fn tpms_abarth124(bb: &BitBuffer) -> Vec<Decoded> {
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }
    let Some(row) = rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;

    let (model, data_len, press_scale, temp_offset, temp_min, temp_max, mic) =
        if bits > 150 && bits < 210 {
            ("Abarth-124Spider", 72usize, 1.38, 50.0, -50.0, 125.0, "CHECKSUM")
        } else if bits > 210 && bits < 400 {
            ("Shenzhen-EGQQ85", 96usize, 3.0, 55.0, -20.0, 80.0, "CRC")
        } else {
            return Vec::new();
        };

    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0xaa, 0xaa, 0xa9], 24) {
        if found + 80 > row.bits {
            break;
        }
        let packet = manchester_decode(row, found + 24, data_len);
        if packet.bits >= data_len {
            let b = row_bytes(&packet, data_len / 8);
            if xor_bytes(&b[..9]) == 0 {
                let temp_c = f64::from(b[6]) - temp_offset;
                if temp_c >= temp_min && temp_c <= temp_max {
                    let crc_ok = data_len != 96 || {
                        let crc_le = (u16::from(b[11]) << 8) | u16::from(b[10]);
                        crc16(0x1021, 0xffff, &b[..10]) == crc_le
                    };
                    if crc_ok {
                        let id = format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3]);
                        out.push(
                            make(model)
                                .device(id)
                                .extra("flags", format!("{:02x}", b[4]))
                                .reading(IsmQuantity::PressureKpa, f64::from(b[5]) * press_scale)
                                .reading(IsmQuantity::TempC, temp_c)
                                .extra("status", b[7].to_string())
                                .extra("mic", mic)
                                .raw(&b),
                        );
                    }
                }
            }
        }
        pos = found + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_ave.c — AVE TPMS (differential Manchester, CRC-8)
// ---------------------------------------------------------------------------
pub fn tpms_ave(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let limit = row.bits;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0xcc, 0xcc, 0xcc, 0xcd], 32) {
        if found + 132 > limit {
            break;
        }
        let mut decoded = false;
        let (packet, _) = differential_manchester(row, found + 32, 160);
        if packet.bits >= 64 {
            let b = row_bytes(&packet, 8);
            if crc8(0x31, 0xff, &b) == 0 {
                let id = (u32::from(b[0]) << 24)
                    | (u32::from(b[1]) << 16)
                    | (u32::from(b[2]) << 8)
                    | u32::from(b[3]);
                let pressure_raw = b[4];
                let temperature = b[5];
                let mode = (b[6] >> 6) & 0x3;
                let battery_raw = (b[6] >> 3) & 0x7;
                let flags = b[6] & 0x7;
                let battery_pct: i32 = match battery_raw {
                    6 => 75,
                    7 => 25,
                    _ => 100,
                };
                let (ratio, offset) = match mode {
                    0 => (2.352, 47.0),
                    2 => (5.491, 18.2),
                    3 => (5.491, 0.0),
                    _ => (2.352, 0.0),
                };
                let pressure = (f64::from(pressure_raw) - offset) * ratio;
                out.push(
                    make("AVE")
                        .device(format!("{id:08x}"))
                        .extra("mode", format!("M{mode}"))
                        .reading(IsmQuantity::PressureKpa, pressure)
                        .reading(IsmQuantity::TempC, f64::from(temperature) - 50.0)
                        .extra("battery_ok", bool_int(battery_raw != 7))
                        .reading(IsmQuantity::BatteryPct, f64::from(battery_pct))
                        .extra("flags", format!("0x{flags:x}"))
                        .extra("mic", "CRC")
                        .raw(&b),
                );
                decoded = true;
            }
        }
        let advance = if decoded { 132 + 31 } else { 31 };
        pos = found + advance;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_bmw.c — BMW Gen4/Gen5 TPMS and Audi TPMS Pressure Alert
// ---------------------------------------------------------------------------
pub fn tpms_bmw(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let Some(pos) = find_from(row, 0, &[0xaa, 0x59], 16) else {
        return Vec::new();
    };
    if pos >= row.bits {
        return Vec::new();
    }

    let mut len_msg = 11usize;
    let mut packet = manchester_decode(row, pos + 16, len_msg * 8);
    if packet.bits < 88 {
        if packet.bits >= 64 {
            len_msg = 8;
        } else {
            return Vec::new();
        }
    }
    packet.invert();
    let b = row_bytes(&packet, len_msg);

    if crc8(0x2f, 0xaa, &b) != 0 {
        return Vec::new();
    }

    let brand_id = b[0];
    let pressure_kpa = f64::from(b[5]) * 2.45;
    let temperature_c = f64::from(b[6]) - 52.0;
    let id = format!("{:02x}{:02x}{:02x}{:02x}", b[1], b[2], b[3], b[4]);

    let model = if len_msg == 11 {
        "BMW-GEN5"
    } else {
        "Audi-PressureAlert"
    };

    let mut d = make(model)
        .device(id)
        .extra("brand", brand_id.to_string())
        .reading(IsmQuantity::PressureKpa, pressure_kpa)
        .reading(IsmQuantity::TempC, temperature_c);

    if len_msg == 8 {
        d = d.extra("alert", "Alert Pressure increase/decrease !");
    } else {
        d = d
            .extra("flags1", b[7].to_string())
            .extra("flags2", b[8].to_string())
            .extra("flags3", b[9].to_string());
    }

    vec![d
        .extra("msg", hex_str(&b))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_citroen.c — Citroen/Peugeot/Fiat FSK Manchester TPMS
// ---------------------------------------------------------------------------
pub fn tpms_citroen(bb: &BitBuffer) -> Vec<Decoded> {
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }
    let Some(row) = rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0xaa, 0xa9], 16) {
        if found + 178 > bits {
            break;
        }
        let packet = manchester_decode(row, found + 16, 88);
        if packet.bits >= 80 {
            let b = row_bytes(&packet, 10);
            if b[6] != 0 && b[7] != 0 && xor_bytes(&b[1..10]) == 0 {
                let id = (u32::from(b[1]) << 24)
                    | (u32::from(b[2]) << 16)
                    | (u32::from(b[3]) << 8)
                    | u32::from(b[4]);
                out.push(
                    make("Citroen")
                        .device(format!("{id:08x}"))
                        .extra("state", format!("{:02x}", b[0]))
                        .extra("flags", (b[5] >> 4).to_string())
                        .extra("repeat", (b[5] & 0x0f).to_string())
                        .reading(IsmQuantity::PressureKpa, f64::from(b[6]) * 1.364)
                        .reading(IsmQuantity::TempC, f64::from(b[7]) - 50.0)
                        .extra("maybe_battery", b[8].to_string())
                        .extra("mic", "CHECKSUM")
                        .raw(&b),
                );
            }
        }
        pos = found + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_ford.c — Ford TPMS (FSK Manchester, simple checksum)
// ---------------------------------------------------------------------------
pub fn tpms_ford(bb: &BitBuffer) -> Vec<Decoded> {
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }

    let mut out = Vec::new();
    for row in &rows {
        let bits = row.bits;
        let mut pos = 0usize;
        while let Some(found) = find_from(row, pos, &[0xaa, 0xa9], 16) {
            if found + 144 > bits {
                break;
            }
            let packet = manchester_decode(row, found + 16, 160);
            if packet.bits >= 64 {
                let b = row_bytes(&packet, 8);
                if (add_bytes(&b[..7]) as u8) == b[7] {
                    let id = (u32::from(b[0]) << 24)
                        | (u32::from(b[1]) << 16)
                        | (u32::from(b[2]) << 8)
                        | u32::from(b[3]);
                    let code = (i32::from(b[4]) << 16)
                        | (i32::from(b[5]) << 8)
                        | i32::from(b[6]);

                    let psibits =
                        (u16::from(b[6] & 0x20) << 3) | u16::from(b[4]);
                    let pressure_psi = f64::from(psibits) * 0.25;

                    let temperature_valid = (b[5] & 0x80) == 0;
                    let temperature_c = f64::from(b[5] & 0x7f) - 56.0;

                    let (learn, moving) = match b[6] & 0x4c {
                        0x08 => (1, 0),
                        0x44 => (0, 1),
                        _ => (0, 0),
                    };
                    let mut unknown = match b[6] & 0x4c {
                        0x08 | 0x04 | 0x44 => 0,
                        other => other,
                    };
                    unknown |= b[6] & 0x90;
                    if unknown != 0 {
                        pos = found + 15;
                        continue;
                    }
                    let unknown_3 = b[6] & 0x3;

                    let mut d = make("Ford")
                        .device(format!("{id:08x}"))
                        .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
                        .extra("pressure_PSI", format!("{pressure_psi:.2}"));
                    if temperature_valid {
                        d = d.reading(IsmQuantity::TempC, temperature_c);
                    }
                    out.push(
                        d.extra("moving", moving.to_string())
                            .extra("learn", learn.to_string())
                            .extra("code", format!("{code:06x}"))
                            .extra("unknown", format!("{unknown:02x}"))
                            .extra("unknown_3", format!("{unknown_3:x}"))
                            .extra("mic", "CHECKSUM")
                            .raw(&b),
                    );
                }
            }
            pos = found + 15;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_honda.c — Honda (TRW PPA-GF33) TPMS
// ---------------------------------------------------------------------------
pub fn tpms_honda(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    // 23 raw bits ending on a deliberately invalid Manchester pair.
    if find_from(row, 0, &[0xda, 0xe3, 0x54], 23) != Some(0) {
        return Vec::new();
    }
    let bitpos = 23usize;
    if bitpos + 128 > row.bits {
        return Vec::new();
    }

    let packet = manchester_decode(row, bitpos, 64);
    if packet.bits < 64 {
        return Vec::new();
    }
    let b = row_bytes(&packet, 8);

    if crc8(0x07, 0x00, &b[..7]) != b[7] {
        return Vec::new();
    }

    let pressure_raw = b[0];
    if pressure_raw > 0 && pressure_raw < 50 {
        return Vec::new();
    }

    let pressure_psi = f64::from(pressure_raw) * 0.2;
    let temperature_c = f64::from(b[1]) - 50.0;
    let id = (u32::from(b[2]) << 24)
        | (u32::from(b[3]) << 16)
        | (u32::from(b[4]) << 8)
        | u32::from(b[5]);
    let flags = b[6];

    vec![make("Honda-TRW")
        .device(format!("{id:08x}"))
        .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
        .extra("pressure_PSI", format!("{pressure_psi:.1}"))
        .reading(IsmQuantity::TempC, temperature_c)
        .extra("flags", format!("{flags:02x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_hyundai_vdo.c — Hyundai TPMS (VDO) FSK Manchester CRC-8
// ---------------------------------------------------------------------------
pub fn tpms_hyundai_vdo(bb: &BitBuffer) -> Vec<Decoded> {
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }
    let Some(row) = rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0xaa, 0xaa, 0xaa, 0xa9], 32) {
        if found + 80 > bits {
            break;
        }
        let packet = manchester_decode(row, found + 32, 80);
        if packet.bits >= 80 {
            let b = row_bytes(&packet, 10);
            if crc8(0x07, 0xaa, &b[..9]) == b[9] {
                let id = (u32::from(b[1]) << 24)
                    | (u32::from(b[2]) << 16)
                    | (u32::from(b[3]) << 8)
                    | u32::from(b[4]);
                out.push(
                    make("Hyundai-VDO")
                        .device(format!("{id:08x}"))
                        .extra("state", b[0].to_string())
                        .extra("flags", (b[5] >> 4).to_string())
                        .extra("repetition", (b[5] & 0x0f).to_string())
                        .reading(IsmQuantity::PressureKpa, f64::from(b[6]) * 1.375)
                        .reading(IsmQuantity::TempC, f64::from(b[7]) - 50.0)
                        .extra("maybe_battery", b[8].to_string())
                        .extra("mic", "CRC")
                        .raw(&b),
                );
            }
        }
        pos = found + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_kia.c — Kia Rio UB III / Hyundai TPMS
// ---------------------------------------------------------------------------
pub fn tpms_kia(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0xed, 0x71], 16) {
        if found + 154 > bits {
            break;
        }
        let start = found + 16;
        let (packet, ipos) = differential_manchester(row, start, 154 - 16);
        if ipos.saturating_sub(start) >= 154 - 16 {
            let b = row_bytes(&packet, 9);
            let unknown1 = b[0] >> 4;
            let pressure = (u32::from(b[0]) << 4) | u32::from(b[1] >> 4);
            let temperature = (u32::from(b[1]) << 4) | u32::from(b[2] >> 4);
            let id = (u32::from(b[2]) << 28)
                | (u32::from(b[3]) << 20)
                | (u32::from(b[4]) << 12)
                | (u32::from(b[5]) << 4)
                | u32::from(b[6] >> 4);
            let unknown2 = (u32::from(b[6]) << 8) | u32::from(b[7]);

            // The last 3 bits in b[8] are beyond the 154-bit packet.
            let crc = b[8] & 0xf8;
            if crc8(0x07, 0x76, &b[..8]) == crc {
                let pressure_psi = f64::from(pressure) / 5.0;
                let temperature_c = f64::from(temperature) - 50.0;
                out.push(
                    make("Kia")
                        .device(format!("{id:08x}"))
                        .extra("unknown1", format!("{unknown1:02x}"))
                        .extra("unknown2", format!("{unknown2:03x}"))
                        .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
                        .extra("pressure_PSI", format!("{pressure_psi:.1}"))
                        .reading(IsmQuantity::TempC, temperature_c)
                        .extra("raw", hex_str(&b))
                        .extra("mic", "CRC")
                        .raw(&b),
                );
            }
        }
        pos = found + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_nissan.c — Nissan FSK 37 bit Manchester TPMS
// ---------------------------------------------------------------------------
fn nissan_checksum(b: &[u8]) -> u8 {
    let mut chk = 0u8;
    for &v in &b[..4] {
        chk = chk.wrapping_add(v >> 7);
        chk = chk.wrapping_add(v >> 5);
        chk = chk.wrapping_add(v >> 3);
        chk = chk.wrapping_add(v >> 1);
        chk = chk.wrapping_add(v << 1);
    }
    chk = chk.wrapping_add(b[4] >> 7);
    chk = chk.wrapping_add(b[4] >> 5);
    chk = chk.wrapping_add(b[4] >> 3);
    !chk & 0x03
}

pub fn tpms_nissan(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0xf5, 0x55, 0x55, 0x55, 0xe0], 36) {
        if found + 77 > bits {
            break;
        }
        let mut packet = manchester_decode(row, found + 36, 113);
        if packet.bits >= 37 {
            packet.invert();
            let b = row_bytes(&packet, 5);
            if nissan_checksum(&b) == 0 {
                let mode = b[0] >> 5;
                let id = (u32::from(b[0] & 0x1f) << 19)
                    | (u32::from(b[1]) << 11)
                    | (u32::from(b[2]) << 3)
                    | u32::from(b[3] >> 5);
                let pressure_raw =
                    (u16::from(b[3] & 0x1f) << 3) | u16::from(b[4] >> 5);
                let pressure_psi = f64::from(pressure_raw) / 4.0 - 3.0;
                let unknown = (b[4] & 0x1f) >> 3;

                out.push(
                    make("Nissan")
                        .device(format!("{id:06x}"))
                        .extra("mode", mode.to_string())
                        .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
                        .extra("pressure_PSI", format!("{pressure_psi:.1}"))
                        .extra("unknown", unknown.to_string())
                        .extra("mic", "CHECKSUM")
                        .raw(&b),
                );
            }
        }
        pos = found + 1;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_toyota.c — Toyota Pacific PMV-C210 (differential Manchester)
// ---------------------------------------------------------------------------
pub fn tpms_toyota(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0xa9, 0xe0], 12) {
        if found + 156 > bits {
            break;
        }
        let start = found + 11;
        let (packet, ipos) = differential_manchester(row, start, 80);
        if ipos.saturating_sub(start) >= 144 {
            let b = row_bytes(&packet, 9);
            if crc8(0x07, 0x80, &b[..8]) == b[8] {
                let id = (u32::from(b[0]) << 24)
                    | (u32::from(b[1]) << 16)
                    | (u32::from(b[2]) << 8)
                    | u32::from(b[3]);
                let status = (b[4] & 0x80) | (b[6] & 0x7f);
                let pressure1 = ((b[4] & 0x7f) << 1) | (b[5] >> 7);
                let temp = ((b[5] & 0x7f) << 1) | (b[6] >> 7);
                let pressure2 = b[7] ^ 0xff;
                if pressure1 == pressure2 {
                    let pressure_psi = f64::from(pressure1) * 0.25 - 7.0;
                    out.push(
                        make("Toyota")
                            .device(format!("{id:08x}"))
                            .extra("status", status.to_string())
                            .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
                            .extra("pressure_PSI", format!("{pressure_psi:.2}"))
                            .reading(IsmQuantity::TempC, f64::from(temp) - 40.0)
                            .extra("mic", "CRC")
                            .raw(&b),
                    );
                }
            }
        }
        pos = found + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_porsche.c — Porsche Boxster/Cayman TPMS (differential Manchester)
// ---------------------------------------------------------------------------
pub fn tpms_porsche(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = find_from(row, pos, &[0x33, 0x33, 0x20], 20) {
        if found + 100 > bits {
            break;
        }
        let (packet, _) = differential_manchester(row, found + 20, 80);
        if packet.bits >= 80 {
            let b = row_bytes(&packet, 10);
            if crc16(0x1021, 0xffff, &b) == 0 {
                let id = (u32::from(b[0]) << 24)
                    | (u32::from(b[1]) << 16)
                    | (u32::from(b[2]) << 8)
                    | u32::from(b[3]);
                let pressure_kpa = (i32::from(b[4]) * 5 / 2) - 100;
                let temperature_c = i32::from(b[5]) - 40;
                let flags = (u16::from(b[6]) << 8) | u16::from(b[7]);

                out.push(
                    make("Porsche")
                        .device(format!("{id:08x}"))
                        .reading(IsmQuantity::PressureKpa, f64::from(pressure_kpa))
                        .reading(IsmQuantity::TempC, f64::from(temperature_c))
                        .extra("flags", format!("{flags:04x}"))
                        .extra("mic", "CRC")
                        .raw(&b),
                );
            }
        }
        pos = found + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_renault.c — Renault Clio/Captur/Zoe TPMS
// ---------------------------------------------------------------------------
pub fn tpms_renault(bb: &BitBuffer) -> Vec<Decoded> {
    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }

    let mut out = Vec::new();
    for row in &rows {
        let bits = row.bits;
        let mut pos = 0usize;
        while let Some(found) = find_from(row, pos, &[0xaa, 0xa9], 16) {
            if found + 160 > bits {
                break;
            }
            let packet = manchester_decode(row, found + 16, 160);
            if packet.bits >= 72 {
                let b = row_bytes(&packet, 9);
                if crc8(0x07, 0x00, &b[..8]) == b[8] {
                    let flags = b[0] >> 2;
                    let id = (u32::from(b[5]) << 16)
                        | (u32::from(b[4]) << 8)
                        | u32::from(b[3]);
                    let pressure_raw =
                        (u16::from(b[0] & 0x03) << 8) | u16::from(b[1]);
                    let pressure_kpa = f64::from(pressure_raw) * 0.75;
                    let temperature_c = f64::from(b[2]) - 30.0;

                    out.push(
                        make("Renault")
                            .device(format!("{id:06x}"))
                            .extra("flags", format!("{flags:02x}"))
                            .reading(IsmQuantity::PressureKpa, pressure_kpa)
                            .reading(IsmQuantity::TempC, temperature_c)
                            .extra("mic", "CRC")
                            .raw(&b),
                    );
                }
            }
            pos = found + 15;
        }
    }
    out
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // tpms_abarth124.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_abarth124,
        ),
        // tpms_ave.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 15.0,
                ..OokSpec::pcm(100.0, 0.0, 400.0)
            },
            tpms_ave,
        ),
        // tpms_bmw.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 6.25,
                ..OokSpec::pcm(25.0, 0.0, 100.0)
            },
            tpms_bmw,
        ),
        // tpms_citroen.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_citroen,
        ),
        // tpms_ford.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_ford,
        ),
        // tpms_honda.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 12.5,
                ..OokSpec::pcm(50.0, 0.0, 200.0)
            },
            tpms_honda,
        ),
        // tpms_hyundai_vdo.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_hyundai_vdo,
        ),
        // tpms_kia.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 12.5,
                ..OokSpec::pcm(50.0, 0.0, 200.0)
            },
            tpms_kia,
        ),
        // tpms_nissan.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 30.0,
                ..OokSpec::pcm(120.0, 0.0, 250.0)
            },
            tpms_nissan,
        ),
        // tpms_toyota.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_toyota,
        ),
        // tpms_porsche.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_porsche,
        ),
        // tpms_renault.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_renault,
        ),
    ]
}
