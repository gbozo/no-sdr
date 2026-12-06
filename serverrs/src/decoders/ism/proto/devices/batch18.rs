//! Batch 18 of the native rtl_433 device port: Schrader/BMW/GM TPMS.
//!
//! These are the `schrader_EG53MA4` … `tpms_jansite_solar` decoders from the
//! upstream device list. Each function follows the corresponding
//! `src/devices/*.c` callback closely and the section comments name the upstream
//! file.
//!
//! The Schrader SMD3MA4 family relies on `bitbuffer_manchester_decode` stopping
//! at the first invalid Manchester pair (it uses the returned position as a
//! length check), so this batch carries a strict local Manchester decoder
//! instead of the lossy helper in `bitbuffer`. The BMW Gen2/Gen3 decoder needs
//! differential Manchester, also local here.
//!
//! `SKIPPED: none` — every device in this batch uses a modulation the native
//! slicer supports.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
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

/// Convert a Fahrenheit reading to the report's Celsius unit.
fn f_to_c(temp_f: f64) -> f64 {
    (temp_f - 32.0) / 1.8
}

/// `bitbuffer_search` restricted to one row, starting at `start`.
fn find_from(row: &BitRow, start: usize, pattern: &[u8], pattern_bits: usize) -> Option<usize> {
    if pattern_bits == 0 || row.bits < pattern_bits || start > row.bits - pattern_bits {
        return None;
    }
    (start..=row.bits - pattern_bits).find(|&at| row.pattern_at(pattern, pattern_bits, at))
}

/// The compact hex strings the C decoders build with `snprintf("%02x…")`.
fn hex_str(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// rtl_433's `bitbuffer_manchester_decode`: stop at the first invalid pair and
/// return the position reached. `max_bits` is the output bit limit (0 means the
/// whole row), exactly like the C routine.
fn manchester_strict(row: &BitRow, start: usize, max_bits: usize) -> (BitRow, usize) {
    let mut out = BitRow::new();
    let mut len = row.bits;
    if max_bits > 0 && len > start + max_bits * 2 {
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
        out.push_bit(bit2);
    }
    (out, ipos)
}

/// rtl_433's `bitbuffer_differential_manchester_decode`.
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

// ---------------------------------------------------------------------------
// schraeder.c — Schrader TPMS EG53MA4 (Saab/Opel/Vauxhall/Chevrolet)
// ---------------------------------------------------------------------------
pub fn schrader_eg53ma4(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    // Check for incorrect number of bits received.
    if row.bits != 120 {
        return Vec::new();
    }

    // Discard the first 40 bits.
    let b = get_bytes(row, 40, 10);

    // No need to decode/extract values for simple test: check serial flags
    // pressure temperature value not zero.
    if b[1] == 0 && b[2] == 0 && b[4] == 0 && b[5] == 0 && b[7] == 0 && b[8] == 0 {
        return Vec::new();
    }

    // Calculate the checksum.
    let checksum = (add_bytes(&b[..9]) & 0xff) as u8;
    if checksum != b[9] {
        return Vec::new();
    }

    let serial_id = (u32::from(b[4]) << 16) | (u32::from(b[5]) << 8) | u32::from(b[6]);
    let flags = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);
    let pressure = u32::from(b[7]) * 25;
    let temperature_f = f64::from(b[8]);

    vec![make("Schrader-EG53MA4")
        .device(format!("{serial_id:06X}"))
        .extra("flags", format!("{flags:08x}"))
        .reading(IsmQuantity::PressureKpa, f64::from(pressure) * 0.1)
        .reading(IsmQuantity::TempC, f_to_c(temperature_f))
        .extra("temperature_F", format!("{temperature_f:.1}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// schraeder.c — Schrader SMD3MA4 (Subaru) / NIS315G3 (Infiniti/Nissan/Renault)
// ---------------------------------------------------------------------------
fn schrader_smd3ma4_family(bb: &BitBuffer, model: &str, pressure_scale: f64) -> Vec<Decoded> {
    // Full preamble is 0xF5555555E; this is its last 16 bits.
    const PREAMBLE: [u8; 2] = [0x55, 0x5e];
    const NUM_BITS_PREAMBLE: usize = 36;
    const NUM_BITS_DATA: usize = 38; // 1 fixed + 3 flags + 24 id + 8 pressure + 2 checksum
    const NUM_BITS_TOTAL_MIN: usize = NUM_BITS_PREAMBLE / 2 + 2 * NUM_BITS_DATA;
    const NUM_BITS_TOTAL_MAX: usize = NUM_BITS_PREAMBLE + 2 * NUM_BITS_DATA + 8;

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let bits = row.bits;

    // Reject wrong length, with a margin of error for a short preamble or extra
    // bits at the end.
    if bits < NUM_BITS_TOTAL_MIN || bits >= NUM_BITS_TOTAL_MAX {
        return Vec::new();
    }

    // Find the preamble tail, keeping its last two (fixed) bits as the start of
    // the data.
    let Some(found) = find_from(row, 0, &PREAMBLE, 16) else {
        return Vec::new();
    };
    let bitpos = found + 14;
    if bitpos + NUM_BITS_DATA * 2 > bits {
        return Vec::new();
    }

    // Check and decode the Manchester bits.
    let (mut packet, ret) = manchester_strict(row, bitpos, NUM_BITS_DATA);
    if ret != bitpos + NUM_BITS_DATA * 2 {
        return Vec::new();
    }
    packet.invert();
    let b = row_bytes(&packet, 5);

    // Reject all-zero data.
    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }

    // Checksum: add all 2-bit groups (including the fixed leading 1-bit)
    // modulo 4, expect 1.
    let mut sum = 0u32;
    for &v in &b[..5] {
        sum += u32::from(v & 0x3)
            + u32::from((v >> 2) & 0x3)
            + u32::from((v >> 4) & 0x3)
            + u32::from((v >> 6) & 0x3);
    }
    if (sum & 0x3) != 1 {
        return Vec::new();
    }

    let flags = (b[0] & 0x70) >> 4;
    let serial_id = (u32::from(b[0] & 0x0f) << 20)
        | (u32::from(b[1]) << 12)
        | (u32::from(b[2]) << 4)
        | u32::from(b[3] >> 4);
    let pressure = (u32::from(b[3] & 0x0f) << 4) | u32::from(b[4] >> 4);

    // Normal driving is flags == 0x7.
    let flag_learn = flags == 0x0;
    let flag_alarm = flags == 0x3;
    let flag_wakeup = flags == 0x5;

    let pressure_psi = f64::from(pressure) * pressure_scale;

    let mut d = make(model)
        .device(format!("{serial_id:06X}"))
        .extra("flags", flags.to_string())
        .reading(IsmQuantity::PressureKpa, pressure_psi * PSI_TO_KPA)
        .extra("pressure_PSI", format!("{pressure_psi:.1}"));
    if flag_learn {
        d = d.extra("learn", "1");
    }
    if flag_alarm {
        d = d.extra("alarm", "1");
    }
    if flag_wakeup {
        d = d.extra("wakeup", "1");
    }

    vec![d.extra("mic", "PARITY").raw(&b)]
}

pub fn schrader_smd3ma4(bb: &BitBuffer) -> Vec<Decoded> {
    schrader_smd3ma4_family(bb, "Schrader-SMD3MA4", 0.2)
}

pub fn schrader_nis315g3(bb: &BitBuffer) -> Vec<Decoded> {
    schrader_smd3ma4_family(bb, "Schrader-NIS315G3", 0.25)
}

// ---------------------------------------------------------------------------
// schraeder.c — Schrader TPMS MRXBC5A4 (BMW)
// ---------------------------------------------------------------------------
pub fn schrader_mrxbc5a4(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    // Check for incorrect number of bits received.
    if row.bits != 61 {
        return Vec::new();
    }

    // Verify the fixed 16-bit wake+sync+start prefix instead of assuming it.
    if find_from(row, 0, &[0x7f, 0xff], 16) != Some(0) {
        return Vec::new();
    }

    // Discard the first 16 bits (wake + sync + start).
    let b = get_bytes(row, 16, 6);

    let serial_id = (u32::from(b[0] & 0x1f) << 19)
        | (u32::from(b[1]) << 11)
        | (u32::from(b[2]) << 3)
        | u32::from(b[3] >> 5);

    // Check serial value not zero or all ones.
    if serial_id == 0 || serial_id == 0x00FF_FFFF {
        return Vec::new();
    }

    // Verify 2-bit integrity check (C1C2) over the 35-bit payload (III+PPP+CC):
    // C1C2 = (even_ones + 2*n - 1) mod 4, over bits 3..38 of the extracted data.
    let mut even_ones = 0i32;
    let mut n = 0i32;
    for i in 3..38 {
        let bit = (b[i / 8] >> (7 - (i % 8))) & 1;
        if bit != 0 {
            n += 1;
            if (i - 3) % 2 == 0 {
                even_ones += 1;
            }
        }
    }
    let c1c2 = (even_ones + 2 * n - 1) & 0x3;
    let c1 = (b[4] >> 3) & 1;
    let c2 = (b[4] >> 2) & 1;
    if c1c2 != i32::from((c1 << 1) | c2) {
        return Vec::new();
    }

    let flags = (b[0] >> 5) & 0x7;
    let pressure = (u32::from(b[3] & 0x1f) << 4) | u32::from(b[4] >> 4);
    let temperature = (u16::from(b[4] & 0x03) << 5) | u16::from(b[5] >> 3);
    let temperature_c = i32::from(temperature) - 50;

    // The 2-bit integrity check only rejects 3 of 4 corrupt payloads; keep the
    // upstream plausibility bound as a second, independent filter.
    if pressure > 450 || temperature_c < -40 || temperature_c > 85 {
        return Vec::new();
    }

    vec![make("Schrader-MRXBC5A4")
        .device(format!("{serial_id:06X}"))
        .extra("flags", format!("{flags:01x}"))
        .reading(IsmQuantity::PressureKpa, f64::from(pressure))
        .reading(IsmQuantity::TempC, f64::from(temperature_c))
        .extra("sleep", if flags == 2 { "True" } else { "False" })
        .extra("mic", "PARITY")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_airpuxem.c — Airpuxem TYH11_EU6_ZQ (FSK, Manchester)
// ---------------------------------------------------------------------------
fn tpms_airpuxem_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    // Decode up to ~200 bits of Manchester into a temp buffer.
    let (dec, _) = manchester_strict(row, bitpos, 354);
    // Need at least 4 ("FIVE") + 64 (CRC'ed data) + 8 (CRC) + 8 (CRC again).
    if dec.bits < 84 {
        return None;
    }

    let b = get_bytes(&dec, 0, 11);

    // Basic structural checks.
    if (b[0] >> 4) != 0x5 {
        return None; // header nibble mismatch
    }

    // CRC over 84 bits starting right after the 4-bit constant header (FIVE).
    let payload = get_bytes(&dec, 4, 8);
    let crc_calc = crc8(0x2f, 0xaa, &payload);

    // Two CRC bytes follow the 4+64-bit payload.
    let crcs = get_bytes(&dec, 4 + 64, 2);
    if crcs[0] != crc_calc {
        return None;
    }

    let id_bytes = get_bytes(&dec, 4, 10);
    let id = (u32::from(id_bytes[0]) << 24)
        | (u32::from(id_bytes[1]) << 16)
        | (u32::from(id_bytes[2]) << 8)
        | u32::from(id_bytes[3]);

    let flags = (id_bytes[4] >> 4) & 0x07;
    let position = id_bytes[4] & 0x07;
    let pressure = (u32::from(id_bytes[5])
        | (u32::from((id_bytes[4] >> 7) & 1) << 8)
        | (u32::from((id_bytes[4] >> 3) & 1) << 9)) as i32
        - 100;
    let temperature = i32::from(id_bytes[6] as i8);
    let battery = id_bytes[7];

    Some(
        make("Airpuxem-TYH11EU6ZQ")
            .device(format!("{id:08x}"))
            .extra("position", position.to_string())
            .extra("flags", flags.to_string())
            .reading(IsmQuantity::PressureKpa, f64::from(pressure))
            .reading(IsmQuantity::TempC, f64::from(temperature))
            .reading(IsmQuantity::BatteryVolts, f64::from(battery) * 0.02)
            .extra("code", hex_str(&b))
            .extra("mic", "CRC")
            .raw(&b),
    )
}

pub fn tpms_airpuxem(bb: &BitBuffer) -> Vec<Decoded> {
    // Full preamble is (hex) 55…56; search the inverted pattern per row.
    const PREAMBLE: [u8; 3] = [0xaa, 0xaa, 0xa9];

    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }

    let mut out = Vec::new();
    for row in &rows {
        let mut bitpos = 0usize;
        while let Some(found) = find_from(row, bitpos, &PREAMBLE, 24) {
            if found + 80 > row.bits {
                break;
            }
            if let Some(d) = tpms_airpuxem_decode(row, found + 24) {
                out.push(d);
            }
            bitpos = found + 2;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_bmw_g3.c — BMW Gen2 and Gen3 TPMS (FSK, differential Manchester)
// ---------------------------------------------------------------------------
pub fn tpms_bmwg3(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    // Preamble = 0xcccd.
    let Some(pos) = find_from(row, 0, &[0xcc, 0xcd], 16) else {
        return Vec::new();
    };

    let (dec, _) = differential_manchester(row, pos + 16, 88); // 11 * 8
    let msg_len = dec.bits;

    // Based on the length decide if Gen2 (10 bytes, 81 bits) or Gen3 (11 bytes,
    // 89 bits).
    let is_gen2 = (80..88).contains(&msg_len);
    if msg_len < 80 {
        return Vec::new();
    }

    let n_bytes = 11 - usize::from(is_gen2);
    let b = row_bytes(&dec, n_bytes);

    if crc16(0x1021, 0x0000, &b) != 0 {
        return Vec::new();
    }

    let pressure_kpa = (f64::from(b[4]) - 43.0) * 2.5;
    let temperature_c = f64::from(b[5]) - 40.0;
    let flags1 = b[6];
    let flags2 = b[7];
    let flags3 = b[8];
    let id = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);

    let model = if is_gen2 { "BMW-GEN2" } else { "BMW-GEN3" };
    let msg = hex_str(&b);

    let mut d = make(model)
        .device(id.to_string())
        .reading(IsmQuantity::PressureKpa, pressure_kpa)
        .reading(IsmQuantity::TempC, temperature_c)
        .extra("flags1", format!("{flags1:08b}"))
        .extra("flags2", format!("{flags2:08b}"));
    if !is_gen2 {
        d = d.extra("flags3", format!("{flags3:08b}"));
    }

    vec![d.extra("msg", msg).extra("mic", "CRC").raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_eezrv.c — EezTire E618 / Carchet / TST-507 (OOK, Manchester)
// ---------------------------------------------------------------------------
pub fn tpms_eezrv(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    // 2 bytes preamble + 1 byte chk + 7 byte data are 80 Manchester coded bits,
    // i.e. 160 PCM half-bits plus a trailing bit.
    if row.bits < 160 {
        return Vec::new();
    }

    let (packet, _) = manchester_strict(row, 0, 0);
    // The decode stops at the first invalid Manchester symbol; the whole packet
    // must be valid and exactly 80 bits (a longer run is e.g. the preamble).
    if packet.bits != 10 * 8 {
        return Vec::new();
    }

    let cc = get_byte(&packet, 16);
    let b = get_bytes(&packet, 24, 7);

    // Verify checksum: if the sum exceeds 0xFF the MSB is set.
    let mut computed_checksum = add_bytes(&b);
    if computed_checksum > 0xff {
        computed_checksum |= 0x80;
    }
    if (computed_checksum & 0xff) as u8 != cc {
        return Vec::new();
    }

    // Reject iMars T240 frames, see tpms_imars_t240.c.
    let mut m = [0u8; 8];
    m[0] = !cc;
    for (i, &v) in b.iter().enumerate() {
        m[i + 1] = !v;
    }
    if m[7] == m[0] && (m[0] & 0x0f) == (m[1] & 0x0f) {
        return Vec::new();
    }

    let flags1 = b[5];
    let flags2 = b[6];

    // Known flags1 bits are 0x80 low battery, 0x20 inflating, 0x10 fast leak and
    // 0x40 observed but unknown; the low nibble is always clear. Known flags2
    // bits are 0x01 the pressure MSB and 0x20 seen during low battery testing.
    if (flags1 & 0x0f) != 0 || (flags2 & 0xde) != 0 {
        return Vec::new();
    }

    let temperature_c = i32::from(b[4]) - 50;
    let fast_leak_detected = (flags1 & 0x10) != 0;
    let infl_detected = (flags1 & 0x20) >> 5 != 0;
    let fast_leak = fast_leak_detected && !infl_detected;
    let pressure_kpa = f64::from((u16::from(flags2 & 0x01) << 8) + u16::from(b[3])) * 2.5;

    let low_batt = flags1 >> 7;

    vec![make("EezTire-E618")
        .device(format!("{:02x}{:02x}{:02x}", b[0], b[1], b[2]))
        .extra("battery_ok", bool_int(low_batt == 0))
        .reading(IsmQuantity::PressureKpa, pressure_kpa)
        .reading(IsmQuantity::TempC, f64::from(temperature_c))
        .extra("flags", format!("{flags1:02x}{flags2:02x}"))
        .extra("fast_leak", bool_int(fast_leak))
        .extra("inflate", bool_int(infl_detected))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_elantra2012.c — Hyundai Elantra / Honda Civic (FSK, Manchester)
// ---------------------------------------------------------------------------
pub fn tpms_elantra2012(bb: &BitBuffer) -> Vec<Decoded> {
    // Preamble = 111000101010101 0x71 0x55.
    const PREAMBLE: [u8; 2] = [0x71, 0x55];

    let mut out = Vec::new();
    for row in &bb.rows {
        let mut bitpos = 0usize;
        while let Some(found) = find_from(row, bitpos, &PREAMBLE, 16) {
            if found + 128 > row.bits {
                break;
            }
            let (packet, _) = manchester_strict(row, found + 16, 64);
            if packet.bits >= 64 {
                let b = row_bytes(&packet, 8);
                if crc8(0x07, 0x00, &b) == 0 {
                    let id = (u32::from(b[2]) << 24)
                        | (u32::from(b[3]) << 16)
                        | (u32::from(b[4]) << 8)
                        | u32::from(b[5]);
                    let flags = b[6];
                    let pressure_kpa = u32::from(b[0]) + 60;
                    let temperature_c = i32::from(b[1]) - 50;
                    let storage = (b[6] & 0x04) >> 2;
                    let battery_low = (b[6] & 0x02) >> 1;
                    let triggered = b[6] & 0x01;

                    out.push(
                        make("Elantra2012")
                            .device(format!("{id:08x}"))
                            .reading(IsmQuantity::PressureKpa, f64::from(pressure_kpa))
                            .reading(IsmQuantity::TempC, f64::from(temperature_c))
                            .extra("battery_ok", bool_int(battery_low == 0))
                            .extra("triggered", triggered.to_string())
                            .extra("storage", storage.to_string())
                            .extra("flags", format!("{flags:x}"))
                            .extra("mic", "CRC")
                            .raw(&b),
                    );
                }
            }
            bitpos = found + 15;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_gear_hive.c — Gear Hive / unbranded aftermarket TPMS
// ---------------------------------------------------------------------------
pub fn tmps_gear_hive(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 2] = [0x25, 0x94];

    let mut out = Vec::new();
    for row in &bb.rows {
        let mut bitpos = 0usize;
        while let Some(found) = find_from(row, bitpos, &SYNC, 16) {
            if found + 16 + 72 > row.bits {
                break;
            }
            let payload_start = found + 16;
            let raw = get_bytes(row, payload_start, 9);

            // Differential XOR decode, seeded from sync byte 0x94.
            let mut p = [0u8; 9];
            p[0] = raw[0] ^ 0x94;
            for i in 1..9 {
                p[i] = raw[i] ^ raw[i - 1];
            }

            // Sanity checks.
            if (p[6] & 0x3c) == 0x20 && (p[7] & 0x3f) == 0x35 {
                let sensor_class = p[1] & 0x0f;
                let counter = (u32::from(p[1] >> 4) << 8) | u32::from(p[0]);
                let id = (u32::from(p[2]) << 16) | (u32::from(p[3]) << 8) | u32::from(p[4]);

                let pressure_raw = p[5];
                let base = ((80 + u32::from(sensor_class) * 64) & 0xff) as u8;
                let pressure_kpa =
                    f64::from((i32::from(pressure_raw) - i32::from(base) + 256) & 0xff) * 6.25;

                let temp_bits = (p[7] >> 6) | ((p[6] & 0x03) << 2);
                let temp_c = f64::from(temp_bits) + 21.0;

                out.push(
                    make("Gear-Hive")
                        .device(format!("{id:06x}"))
                        .extra("counter", counter.to_string())
                        .reading(IsmQuantity::PressureKpa, pressure_kpa)
                        .reading(IsmQuantity::TempC, temp_c)
                        .extra("mic", "CHECKSUM")
                        .raw(&raw),
                );
            }
            bitpos = found + 16;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_gm.c — GM Aftermarket TPMS
// ---------------------------------------------------------------------------
pub fn tpms_gm(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    if row.bits != 130 {
        return Vec::new();
    }

    let b = get_bytes(row, 0, 17);

    if b[0..6].iter().any(|&v| v != 0) {
        return Vec::new();
    }

    // Checksum skips preamble.
    let mut computed_checksum = 0u32;
    let mut all_zero = true;
    for &v in &b[6..15] {
        computed_checksum += u32::from(v);
        all_zero &= v == 0;
    }
    if (computed_checksum & 0xFF) as u8 != b[15] {
        return Vec::new();
    }
    // An all-zero payload trivially passes the checksum; reject it rather than
    // reporting a bogus id-0/learn-mode/-60 C reading.
    if all_zero && b[15] == 0 {
        return Vec::new();
    }

    let sensor_id = (u64::from(b[8]) << 32)
        | (u64::from(b[9]) << 24)
        | (u64::from(b[10]) << 16)
        | (u64::from(b[11]) << 8)
        | u64::from(b[12]);
    let flags = (u16::from(b[6]) << 8) | u16::from(b[7]);

    let pressure_kpa = f64::from(b[13]) * 2.75;
    let temperature_c = f64::from(b[14]) - 60.0;

    let bit8 = (flags >> 8) & 1;
    let bit1 = (flags >> 1) & 1;
    let bit0 = flags & 1;

    let learn_mode = bit8 == 0 && bit1 == 0 && bit0 == 0;
    let battery_ok = (flags >> 5) & 1 == 0;

    vec![make("GM-Aftermarket")
        .device(sensor_id.to_string())
        .extra("flags", flags.to_string())
        .extra("learn_mode", bool_int(learn_mode))
        .extra("battery_ok", bool_int(battery_ok))
        .reading(IsmQuantity::PressureKpa, pressure_kpa)
        .reading(IsmQuantity::TempC, temperature_c)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_imars_t240.c — iMars T240 TPMS
// ---------------------------------------------------------------------------
pub fn tpms_imars_t240(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let len = row.bits;

    let Some(pos) = find_from(row, 0, &[0xaa, 0xaa, 0xaa], 24) else {
        return Vec::new();
    };
    if len - pos < 160 {
        return Vec::new();
    }

    let (mut packet, _) = manchester_strict(row, pos + 32, 64);
    packet.invert();

    if packet.bits < 64 {
        return Vec::new();
    }
    let b = row_bytes(&packet, 8);

    if b[7] != b[0] {
        return Vec::new();
    }
    if (b[0] & 0x0f) != (b[1] & 0x0f) {
        return Vec::new();
    }
    let checksum = b[3].wrapping_add(b[4]);
    if checksum != 0x41 && checksum != 0x3c {
        return Vec::new();
    }

    let code = hex_str(&b[..7]);

    vec![make("iMars-T240")
        .device(code.clone())
        .extra("code", code)
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tpms_jansite.c — Jansite TPMS Model TY02S (upstream disabled: no checksum)
// ---------------------------------------------------------------------------
pub fn tpms_jansite(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0xaa, 0xa9]; // after invert

    let mut rows = bb.rows.clone();
    for row in &mut rows {
        row.invert();
    }
    let Some(row) = rows.first() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut bitpos = 0usize;
    while let Some(found) = find_from(row, bitpos, &PREAMBLE, 24) {
        if found + 80 > row.bits {
            break;
        }
        let (packet, _) = manchester_strict(row, found + 24, 56);
        if packet.bits >= 56 {
            let b = row_bytes(&packet, 7);
            let id = (u32::from(b[0]) << 20)
                | (u32::from(b[1]) << 12)
                | (u32::from(b[2]) << 4)
                | u32::from(b[3] >> 4);
            let flags = b[3] & 0x0F;
            let pressure = b[4];
            let temperature = b[5];

            out.push(
                make("Jansite")
                    .device(format!("{id:07x}"))
                    .extra("flags", flags.to_string())
                    .reading(IsmQuantity::PressureKpa, f64::from(pressure) * 1.7)
                    .reading(IsmQuantity::TempC, f64::from(temperature) - 50.0)
                    .extra("code", hex_str(&b))
                    .raw(&b),
            );
        }
        bitpos = found + 2;
    }
    out
}

// ---------------------------------------------------------------------------
// tpms_jansite_solar.c — Jansite TPMS Model Solar
// ---------------------------------------------------------------------------
pub fn tpms_jansite_solar(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xa6, 0xa6, 0x5a];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut bitpos = 0usize;
    while let Some(found) = find_from(row, bitpos, &PREAMBLE, 24) {
        if found + 80 > row.bits {
            break;
        }
        let (mut packet, _) = manchester_strict(row, found, 88);
        packet.invert();
        if packet.bits >= 88 {
            let b = row_bytes(&packet, 11);

            // Check for sync.
            if (u16::from(b[0]) << 8 | u16::from(b[1])) == 0xdd33 {
                // CRC-16/BUYPASS over the 7 bytes after the sync.
                let crc_calc = crc16(0x8005, 0x0000, &b[2..9]);
                if (u16::from(b[9]) << 8 | u16::from(b[10])) == crc_calc {
                    let id = (u32::from(b[2]) << 16) | (u32::from(b[3]) << 8) | u32::from(b[4]);
                    let flags = b[5];
                    let temperature = b[6];
                    let pressure = b[7];

                    out.push(
                        make("Jansite-Solar")
                            .device(format!("{id:06x}"))
                            .extra("flags", flags.to_string())
                            .reading(IsmQuantity::PressureKpa, f64::from(pressure) * 1.6)
                            .reading(IsmQuantity::TempC, f64::from(temperature) - 55.0)
                            .extra("code", hex_str(&b[2..11]))
                            .extra("mic", "CRC")
                            .raw(&b),
                    );
                }
            }
        }
        bitpos = found + 2;
    }
    out
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // schraeder.c: OOK_PULSE_MANCHESTER_ZEROBIT, s=123, r=300
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 30.75,
                ..OokSpec::manchester(123.0, 300.0)
            },
            schrader_eg53ma4,
        ),
        // schraeder.c: OOK_PULSE_PCM, s=l=120, r=480
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 30.0,
                ..OokSpec::pcm(120.0, 0.0, 480.0)
            },
            schrader_smd3ma4,
        ),
        // schraeder.c: OOK_PULSE_PCM, s=l=120, r=480
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 30.0,
                ..OokSpec::pcm(120.0, 0.0, 480.0)
            },
            schrader_nis315g3,
        ),
        // schraeder.c: OOK_PULSE_MANCHESTER_ZEROBIT, s=123, r=800
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 30.75,
                ..OokSpec::manchester(123.0, 800.0)
            },
            schrader_mrxbc5a4,
        ),
        // tpms_airpuxem.c: FSK_PULSE_PCM, s=l=52, r=150
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_airpuxem,
        ),
        // tpms_bmw_g3.c: FSK_PULSE_PCM, s=l=52, r=160
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 160.0)
            },
            tpms_bmwg3,
        ),
        // tpms_eezrv.c: OOK_PULSE_PCM, s=l=50, r=120
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 12.5,
                ..OokSpec::pcm(50.0, 0.0, 120.0)
            },
            tpms_eezrv,
        ),
        // tpms_elantra2012.c: FSK_PULSE_PCM, s=l=49, r=200
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 12.25,
                ..OokSpec::pcm(49.0, 0.0, 200.0)
            },
            tpms_elantra2012,
        ),
        // tpms_gear_hive.c: OOK_PULSE_MANCHESTER_ZEROBIT, s=120, l=224, r=800
        Protocol::ook(
            RTL433,
            OokSpec {
                long_us: 224.0,
                gap_limit_us: 0.0,
                tolerance_us: 30.0,
                ..OokSpec::manchester(120.0, 800.0)
            },
            tmps_gear_hive,
        ),
        // tpms_gm.c: OOK_PULSE_MANCHESTER_ZEROBIT, s=120, r=15600
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 30.0,
                ..OokSpec::manchester(120.0, 15600.0)
            },
            tpms_gm,
        ),
        // tpms_imars_t240.c: OOK_PULSE_PCM, s=l=50, r=200
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 12.5,
                ..OokSpec::pcm(50.0, 0.0, 200.0)
            },
            tpms_imars_t240,
        ),
        // tpms_jansite.c: FSK_PULSE_PCM, s=l=52, r=150 (upstream disabled)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 13.0,
                ..OokSpec::pcm(52.0, 0.0, 150.0)
            },
            tpms_jansite,
        ),
        // tpms_jansite_solar.c: FSK_PULSE_PCM, s=l=51, r=5000
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 12.75,
                ..OokSpec::pcm(51.0, 0.0, 5000.0)
            },
            tpms_jansite_solar,
        ),
    ]
}
