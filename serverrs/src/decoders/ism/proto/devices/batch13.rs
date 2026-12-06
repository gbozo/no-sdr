//! Batch 13 of the native rtl_433 device port.
//!
//! These are the `OOK_PULSE_MANCHESTER_ZEROBIT` devices from the `a` … `v` range
//! of the upstream list: the Ambient Weather and Cotech weather stations, the
//! Itron ERT meters, ESA energy counters, the IBIS beacon, the Maverick BBQ
//! thermometer and friends. Each function follows the corresponding
//! `src/devices/*.c` callback closely; the section comments name the upstream
//! file.
//!
//! The local Manchester slicer is a port of rtl_433's
//! `pulse_slicer_manchester_zerobit`, so it emits the same bit stream as
//! upstream. Devices that decode that stream directly (`bitbuffer_extract_bytes`
//! after a preamble search) do so here too; the one device that runs
//! `bitbuffer_manchester_decode` over it (`maverick_et73x.c`) calls
//! [`manchester_decode_strict`].
//!
//! `cotech_ft0203` and `esa` are `.disabled = 1` upstream; they are ported
//! anyway because the registry does not model the disabled flag.
//!
//! `vivint.c` accepts per-device keystream seeds through `.create_fn`. There is
//! no registration path for decoder arguments here, so the port covers the
//! no-seed behaviour: the frame is validated and the raw payload reported in
//! the `data` field.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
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

/// A lowercase hex string with no separators (`sprintf("%02x")` in a loop).
fn hex_compact(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Convert a Fahrenheit reading to the report's Celsius unit.
fn f_to_c(temp_f: f64) -> f64 {
    (temp_f - 32.0) / 1.8
}

/// `bitbuffer_search` with a start offset.
fn find_pattern_from(row: &BitRow, pattern: &[u8], bits: usize, from: usize) -> Option<usize> {
    if bits == 0 || row.bits < bits || from > row.bits - bits {
        return None;
    }
    (from..=row.bits - bits).find(|&at| row.pattern_at(pattern, bits, at))
}

/// rtl_433's `bitbuffer_manchester_decode`: `10` is a zero and `01` is a one,
/// and a pair of equal chips ends the frame.
///
/// [`crate::decoders::ism::bitbuffer::manchester_decode`] deliberately keeps
/// going across a violation so bit positions survive for decoders that check a
/// checksum afterwards. Maverick has no checksum, so the strict stop matters.
fn manchester_decode_strict(row: &BitRow, start: usize, max_bits: usize) -> BitRow {
    let mut out = BitRow::new();
    let mut end = row.bits;
    if max_bits != 0 && end > start + max_bits * 2 {
        end = start + max_bits * 2;
    }
    let mut ipos = start;
    while ipos < end {
        let a = row.get_bit(ipos);
        let b = row.get_bit(ipos + 1);
        ipos += 2;
        if a == b {
            break;
        }
        out.push_bit(b);
    }
    out
}

// ---------------------------------------------------------------------------
// ambient_weather.c — Ambient Weather F007TH, TFA 30.3208.02, SwitchDoc F016TH
// ---------------------------------------------------------------------------
fn ambient_weather_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let b = get_bytes(row, bitpos, 6);

    let expected = b[5];
    let calculated = lfsr_digest8(&b[..5], 0x98, 0x3e) ^ 0x64;
    if expected != calculated {
        return None;
    }

    let device_id = b[1];
    let battery_low = (b[2] & 0x80) != 0;
    let channel = ((b[2] & 0x70) >> 4) + 1;
    let temp_raw = (u16::from(b[2] & 0x0f) << 8) | u16::from(b[3]);
    let temp_f = (f64::from(temp_raw) - 400.0) * 0.1;
    let humidity = b[4];

    if humidity > 100 {
        return None;
    }
    if !(-40.0..344.0).contains(&temp_f) {
        return None;
    }

    Some(
        make("Ambientweather-F007TH")
            .device(device_id.to_string())
            .reading(IsmQuantity::TempC, f_to_c(temp_f))
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(!battery_low))
            .extra("mic", "CRC")
            .raw(&b),
    )
}

pub fn ambient_weather(bb: &BitBuffer) -> Vec<Decoded> {
    // A 12-bit preamble, then the frame starts eight bits into it.
    const PREAMBLE: [u8; 2] = [0x01, 0x45];
    const PREAMBLE_INV: [u8; 2] = [0xfd, 0x45];

    for row in &bb.rows {
        let mut bitpos = 0;
        while let Some(pos) = find_pattern_from(row, &PREAMBLE, 12, bitpos) {
            if pos + 8 + 6 * 8 > row.bits {
                break;
            }
            if let Some(d) = ambient_weather_decode(row, pos + 8) {
                return vec![d];
            }
            bitpos = pos + 16;
        }
        let mut bitpos = 0;
        while let Some(pos) = find_pattern_from(row, &PREAMBLE_INV, 12, bitpos) {
            if pos + 8 + 6 * 8 > row.bits {
                break;
            }
            if let Some(d) = ambient_weather_decode(row, pos + 8) {
                return vec![d];
            }
            bitpos = pos + 15;
        }
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// cotech_36_7959.c — Cotech 36-7959 / SwitchDoc FT020T weather station
// ---------------------------------------------------------------------------
pub fn cotech_36_7959(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 2] = [0x01, 0x40]; // 12 bits

    if bb.rows.len() > 2 {
        return Vec::new();
    }
    let short0 = bb.rows.first().is_none_or(|r| r.bits < 112);
    let short1 = bb.rows.get(1).is_none_or(|r| r.bits < 112);
    if short0 && short1 {
        return Vec::new();
    }

    let mut b = None;
    for row in &bb.rows {
        let Some(pos) = row.find_pattern(&PREAMBLE, 12) else {
            continue;
        };
        let pos = pos + 12;
        if pos + 112 > row.bits {
            continue;
        }
        b = Some(get_bytes(row, pos, 14));
        break;
    }
    let Some(b) = b else {
        return Vec::new();
    };

    if crc8(0x31, 0xc0, &b) != 0 {
        return Vec::new();
    }

    let id = (u16::from(b[0] & 0x0f) << 4) | u16::from(b[1] >> 4);
    let batt_low = (b[1] & 0x08) >> 3;
    let deg_msb = (b[1] & 0x04) >> 2;
    let gust_msb = (b[1] & 0x02) >> 1;
    let wind_msb = b[1] & 0x01;
    let wind = (u16::from(wind_msb) << 8) | u16::from(b[2]);
    let gust = (u16::from(gust_msb) << 8) | u16::from(b[3]);
    let wind_dir = (u16::from(deg_msb) << 8) | u16::from(b[4]);
    let rain = (u16::from(b[5] & 0x0f) << 8) | u16::from(b[6]);
    let temp_raw = (u16::from(b[7] & 0x0f) << 8) | u16::from(b[8]);
    let humidity = b[9];
    let light_lux = (u32::from(b[10]) << 8) | u32::from(b[11]) | (u32::from(b[7] & 0x80) << 9);
    let uvi = b[12];
    let light_is_valid = uvi <= 150;

    // Upstream computes this in Celsius but labels the field Fahrenheit.
    let temp_f = (f64::from(temp_raw) - 400.0) * 0.1;

    let mut d = make("Cotech-367959")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, f_to_c(temp_f))
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .reading(IsmQuantity::RainMm, f64::from(rain) * 0.1)
        .reading(IsmQuantity::WindDirDeg, f64::from(wind_dir))
        .reading(IsmQuantity::WindAvgMs, f64::from(wind) * 0.1)
        .reading(IsmQuantity::WindGustMs, f64::from(gust) * 0.1);
    if light_is_valid {
        d = d
            .reading(IsmQuantity::LuxLx, f64::from(light_lux))
            .reading(IsmQuantity::UvIndex, f64::from(uvi) * 0.1);
    }
    vec![d
        .extra("battery_ok", bool_int(batt_low == 0))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// cotech_ft0203.c — Cotech FT0203 / 18-3676 anemometer (upstream disabled)
// ---------------------------------------------------------------------------
pub fn cotech_ft0203(bb: &BitBuffer) -> Vec<Decoded> {
    const NUM_BYTES: usize = 9;

    for row in &bb.rows {
        if row.bits < NUM_BYTES * 8 {
            continue;
        }
        for pos in 0..=row.bits - NUM_BYTES * 8 {
            let b = get_bytes(row, pos, NUM_BYTES);
            if b[0] != 0x14 || b[6] != 0xff || b[7] != 0xff {
                continue;
            }
            if crc8(0x31, 0xc0, &b) != 0 {
                continue;
            }

            let id = (u16::from(b[1]) << 3) | u16::from(b[2] >> 5);
            let battery_ok = (b[2] >> 4) & 0x1;
            let dir_msb = (b[2] >> 2) & 0x1;
            let gust_msb = (b[2] >> 1) & 0x1;
            let avg_msb = b[2] & 0x1;
            let avg_raw = (u16::from(avg_msb) << 8) | u16::from(b[3]);
            let gust_raw = (u16::from(gust_msb) << 8) | u16::from(b[4]);
            let dir_deg = (u16::from(dir_msb) << 8) | u16::from(b[5]);

            return vec![make("Cotech-FT0203")
                .device(id.to_string())
                .extra("battery_ok", bool_int(battery_ok != 0))
                .reading(IsmQuantity::WindDirDeg, f64::from(dir_deg))
                .reading(IsmQuantity::WindAvgMs, f64::from(avg_raw) * 0.1)
                .reading(IsmQuantity::WindGustMs, f64::from(gust_raw) * 0.1)
                .extra("mic", "CRC")
                .raw(&b)];
        }
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// ert_idm.c — Itron ERT Interval Data Message (IDM) and Net IDM
// ---------------------------------------------------------------------------
const IDM_PACKET_BYTES: usize = 92;
const IDM_PACKET_BITLEN: usize = 720;

fn meter_type_name(ert_type: u8) -> &'static str {
    match ert_type & 0x0f {
        4 | 5 | 7 | 8 => "Electric",
        0 | 1 | 2 | 9 | 12 => "Gas",
        3 | 11 | 13 => "Water",
        _ => "unknown",
    }
}

/// Shared preamble/CRC/alignment checks for both IDM variants.
fn idm_packet(bb: &BitBuffer) -> Option<(usize, Vec<u8>)> {
    let row = bb.rows.first()?;
    if row.bits < IDM_PACKET_BITLEN {
        return None;
    }
    let sync_index = row.find_pattern(&[0x16, 0xA3, 0x1C], 24)?;
    if row.bits - sync_index < IDM_PACKET_BITLEN {
        return None;
    }
    let b = get_bytes(row, sync_index, IDM_PACKET_BYTES);

    let packet_crc = (u16::from(b[88]) << 8) | u16::from(b[89]);
    if crc16(0x1021, 0xD895, &b[2..88]) != packet_crc {
        return None;
    }
    Some((sync_index, b))
}

pub fn ert_idm(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some((sync_index, b)) = idm_packet(bb) else {
        return Vec::new();
    };

    let ert_type = b[6];
    let ert_serial = (u32::from(b[7]) << 24)
        | (u32::from(b[8]) << 16)
        | (u32::from(b[9]) << 8)
        | u32::from(b[10]);

    let intervals: Vec<String> = (0..47)
        .map(|j| get_bits(row, sync_index + 31 * 8 + j * 9, 9).to_string())
        .collect();

    vec![make("IDM")
        .device(ert_serial.to_string())
        .extra("PacketTypeID", format!("0x{:02X}", b[2]))
        .extra("PacketLength", b[3].to_string())
        .extra("ApplicationVersion", b[5].to_string())
        .extra("ERTType", format!("0x{:02X}", ert_type))
        .extra("ERTSerialNumber", ert_serial.to_string())
        .extra("ConsumptionIntervalCount", b[11].to_string())
        .extra("ModuleProgrammingState", format!("0x{:02X}", b[12]))
        .extra("TamperCounters", format!("0x{}", hex_compact(&b[13..19])))
        .extra(
            "AsynchronousCounters",
            format!("0x{:02X}", (u16::from(b[19]) << 8) | u16::from(b[20])),
        )
        .extra("PowerOutageFlags", format!("0x{}", hex_compact(&b[21..27])))
        .extra(
            "LastConsumptionCount",
            ((u32::from(b[27]) << 24)
                | (u32::from(b[28]) << 16)
                | (u32::from(b[29]) << 8)
                | u32::from(b[30]))
            .to_string(),
        )
        .extra(
            "DifferentialConsumptionIntervals",
            format!("[{}]", intervals.join(", ")),
        )
        .extra(
            "TransmitTimeOffset",
            ((u16::from(b[84]) << 8) | u16::from(b[85])).to_string(),
        )
        .extra(
            "MeterIdCRC",
            format!("0x{:04X}", (u16::from(b[86]) << 8) | u16::from(b[87])),
        )
        .extra(
            "PacketCRC",
            format!("0x{:04X}", (u16::from(b[88]) << 8) | u16::from(b[89])),
        )
        .extra("MeterType", meter_type_name(ert_type))
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn ert_netidm(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let Some((sync_index, b)) = idm_packet(bb) else {
        return Vec::new();
    };

    let ert_type = b[6];
    let ert_serial = (u32::from(b[7]) << 24)
        | (u32::from(b[8]) << 16)
        | (u32::from(b[9]) << 8)
        | u32::from(b[10]);

    let intervals: Vec<String> = (0..27)
        .map(|j| get_bits(row, sync_index + 36 * 8 + j * 14, 14).to_string())
        .collect();

    vec![make("NETIDM")
        .device(ert_serial.to_string())
        .extra("PacketTypeID", format!("0x{:02X}", b[2]))
        .extra("PacketLength", b[3].to_string())
        .extra("ApplicationVersion", b[5].to_string())
        .extra("ERTType", format!("0x{:02X}", ert_type))
        .extra("ERTSerialNumber", ert_serial.to_string())
        .extra("ConsumptionIntervalCount", b[11].to_string())
        .extra("ModuleProgrammingState", format!("0x{:02X}", b[12]))
        .extra("TamperCounters", format!("0x{}", hex_compact(&b[13..19])))
        .extra("Unknown_field_1", format!("0x{}", hex_compact(&b[19..26])))
        .extra(
            "LastGenerationCount",
            ((u32::from(b[26]) << 16) | (u32::from(b[27]) << 8) | u32::from(b[28])).to_string(),
        )
        .extra("Unknown_field_2", format!("0x{}", hex_compact(&b[29..32])))
        .extra(
            "LastConsumptionCount",
            ((u32::from(b[32]) << 24)
                | (u32::from(b[33]) << 16)
                | (u32::from(b[34]) << 8)
                | u32::from(b[35]))
            .to_string(),
        )
        .extra(
            "DifferentialConsumptionIntervals",
            format!("[{}]", intervals.join(", ")),
        )
        .extra(
            "TransmitTimeOffset",
            ((u16::from(b[84]) << 8) | u16::from(b[85])).to_string(),
        )
        .extra(
            "MeterIdCRC",
            format!("0x{:04X}", (u16::from(b[86]) << 8) | u16::from(b[87])),
        )
        .extra(
            "PacketCRC",
            format!("0x{:04X}", (u16::from(b[88]) << 8) | u16::from(b[89])),
        )
        .extra("MeterType", meter_type_name(ert_type))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// ert_scm.c — Itron ERT Standard Consumption Message
// ---------------------------------------------------------------------------
pub fn ert_scm(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits != 96 {
        return Vec::new();
    }
    let b = row_bytes(row, 12);

    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }
    if crc16(0x6F63, 0, &b[2..12]) != 0 {
        return Vec::new();
    }

    let physical_tamper = (b[3] & 0xC0) >> 6;
    let ert_type = (b[3] >> 2) & 0x0F;
    let encoder_tamper = b[3] & 0x03;
    let consumption_data = (u32::from(b[4]) << 16) | (u32::from(b[5]) << 8) | u32::from(b[6]);
    let ert_id = (u32::from(b[2] & 0x06) << 23)
        | (u32::from(b[7]) << 16)
        | (u32::from(b[8]) << 8)
        | u32::from(b[9]);

    vec![make("ERT-SCM")
        .device(ert_id.to_string())
        .extra("physical_tamper", physical_tamper.to_string())
        .extra("ert_type", ert_type.to_string())
        .extra("encoder_tamper", encoder_tamper.to_string())
        .extra("consumption_data", consumption_data.to_string())
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// esa.c — ELV Energy Counter ESA 1000/2000, GIRA EHZ (upstream disabled)
// ---------------------------------------------------------------------------
fn decrypt_esa(b: &mut [u8], blen: usize) -> u16 {
    let mut pos = 0usize;
    let mut salt = 0x89u8;
    let mut crc = 0u16;

    for _ in 0..blen.saturating_sub(3) {
        let byte = b[pos];
        crc = crc.wrapping_add(u16::from(byte));
        b[pos] ^= salt;
        pos += 1;
        salt = byte.wrapping_add(0x24);
    }
    crc = crc.wrapping_add(u16::from(b[pos]));
    b[pos] ^= 0xff;

    let stored = (u16::from(b[blen - 2]) << 8) | u16::from(b[blen - 1]);
    stored.wrapping_sub(crc)
}

pub fn esa_energy(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let len = row.bits;
    if !(len == 176 || len == 160) || bb.rows.len() != 1 {
        return Vec::new();
    }

    // Drop the first two bytes, then decrypt the rest in place.
    let mut b = row.extract(16, len - 16);
    let blen = len / 8 - 2;
    let crc = decrypt_esa(&mut b, blen);

    if crc == 0xf00f {
        let is_retry = b[0] >> 7;
        let sequence_id = b[0] & 0x7f;
        let deviceid = (u16::from(b[1]) << 8) | u16::from(b[2]);
        let impulses_val = (u16::from(b[9]) << 8) | u16::from(b[10]);
        let impulses_total = (u32::from(b[5]) << 24)
            | (u32::from(b[6]) << 16)
            | (u32::from(b[7]) << 8)
            | u32::from(b[8]);
        let impulse_constant = ((u16::from(b[14]) << 8) | u16::from(b[15])) ^ u16::from(b[1]);
        let energy_total_val = f64::from(impulses_total) / f64::from(impulse_constant);
        let energy_impulse_val = f64::from(impulses_val) / f64::from(impulse_constant);

        let model = match b[3] {
            0x01 => "ESAx000WZ",
            0x03 => "ESA1000Z",
            _ => "ESA-unknown",
        };

        vec![make(model)
            .device(deviceid.to_string())
            .extra("impulses", impulses_val.to_string())
            .extra("impulses_total", impulses_total.to_string())
            .extra("impulse_constant", impulse_constant.to_string())
            .reading(IsmQuantity::EnergyKwh, energy_total_val)
            .extra("impulse_kWh", format!("{energy_impulse_val}"))
            .extra("sequence_id", sequence_id.to_string())
            .extra("is_retry", is_retry.to_string())
            .extra("mic", "CRC")
            .raw(&b)]
    } else if crc == 0xee11 {
        let is_retry = (b[0] >> 6) & 0x01;
        let sequence_id = b[0] & 0x3f;
        let deviceid = (u16::from(b[1]) << 8) | u16::from(b[2]);
        let status = (u16::from(b[3]) << 8) | u16::from(b[4]);
        let impulses_val = (u16::from(b[11]) << 8) | u16::from(b[12]);
        let impulses_total = (u32::from(b[8]) << 16) | (u32::from(b[9]) << 8) | u32::from(b[10]);
        let impulse_constant = (u16::from(b[16]) << 8) | u16::from(b[17] ^ b[1]);
        let energy_total_val = f64::from(impulses_total) / f64::from(impulse_constant);
        let energy_impulse_val = f64::from(impulses_val) / f64::from(impulse_constant);
        let power = (u16::from(b[6]) << 8) | u16::from(b[7]);

        vec![make("Gira-EHZ")
            .device(deviceid.to_string())
            .extra("impulses", impulses_val.to_string())
            .extra("impulses_total", impulses_total.to_string())
            .extra("impulse_constant", impulse_constant.to_string())
            .reading(IsmQuantity::EnergyKwh, energy_total_val)
            .extra("impulse_kWh", format!("{energy_impulse_val}"))
            .extra("sequence_id", sequence_id.to_string())
            .extra("is_retry", is_retry.to_string())
            .extra("status", status.to_string())
            .reading(IsmQuantity::PowerW, f64::from(power))
            .extra("mic", "CRC")
            .raw(&b)]
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// ibis_beacon.c — IBIS vehicle information beacon
// ---------------------------------------------------------------------------
pub fn ibis_beacon(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if bb.rows.len() != 1 || !(232..=250).contains(&row.bits) {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&[0xab], 8) else {
        return Vec::new();
    };
    if pos > 26 {
        return Vec::new();
    }
    let pos = pos + 8;
    if row.bits - pos < 224 {
        return Vec::new();
    }

    let msg = get_bytes(row, pos, 28);
    let crc_calculated = crc16(0x8005, 0, &msg[..26]);
    let crc = (u16::from(msg[26]) << 8) | u16::from(msg[27]);
    if crc != crc_calculated {
        return Vec::new();
    }

    let id = (u16::from(msg[5] & 0x0f) << 12)
        | (u16::from(msg[6]) << 4)
        | u16::from((msg[7] & 0xf0) >> 4);
    let counter = (u32::from(msg[20]) << 24)
        | (u32::from(msg[21]) << 16)
        | (u32::from(msg[22]) << 8)
        | u32::from(msg[23]);

    vec![make("IBIS-Beacon")
        .device(id.to_string())
        .extra("counter", counter.to_string())
        .extra("code", hex_compact(&msg))
        .extra("mic", "CRC")
        .raw(&msg)]
}

// ---------------------------------------------------------------------------
// maverick_et73x.c — Maverick ET-732/733 BBQ thermometer
// ---------------------------------------------------------------------------
pub fn maverick_et73x(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    // 104 raw half-bits, 52 bits payload.
    if row.bits != 104 {
        return Vec::new();
    }
    let head = row_bytes(row, 3);
    if head[0] != 0x55 || head[1] != 0x66 || head[2] != 0x6a {
        return Vec::new();
    }

    let mc = manchester_decode_strict(row, 0, 104);
    if mc.bits < 52 {
        return Vec::new();
    }

    let b = row_bytes(&mc, 7);
    let flags = b[1] & 0x0f;
    let temp1 = (u16::from(b[2]) << 2) | u16::from((b[3] & 0xc0) >> 6);
    let temp2 = (u16::from(b[3] & 0x3f) << 4) | u16::from((b[4] & 0xf0) >> 4);
    let digest = (u16::from(b[4] & 0x0f) << 12) | (u16::from(b[5]) << 4) | u16::from(b[6] >> 4);

    let temp1_c = f64::from(temp1) - 532.0;
    let temp2_c = f64::from(temp2) - 532.0;

    let status = match flags {
        2 => "default",
        7 => "init",
        _ => "unknown",
    };

    let chk = mc.extract(12, 24);
    let id = lfsr_digest16(&chk, 0x8810, 0xdd38) ^ digest;

    vec![make("Maverick-ET73x")
        .device(id.to_string())
        .extra("status", status)
        .reading(IsmQuantity::TempC, temp1_c)
        .reading(IsmQuantity::TempC, temp2_c)
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// revolt_zx7717.c — Revolt ZX-7717-675 433 MHz power meter
// ---------------------------------------------------------------------------
pub fn revolt_zx7717(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let row_len = row.bits;
    if !(15 * 8..=22 * 8).contains(&row_len) {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&[0x2a], 8) else {
        return Vec::new();
    };
    let pos = pos + 8;
    if pos > 16 {
        return Vec::new();
    }
    let len = row.bits - pos;

    let mut b = row.extract(pos, len);
    reflect_bytes(&mut b);

    let msg_len = usize::from(b[0]);
    if msg_len < 1 {
        return Vec::new();
    }
    if len < (msg_len + 1) * 8 {
        return Vec::new();
    }
    let sum = add_bytes(&b[..msg_len]);
    if u32::from(b[msg_len]) != (sum & 0xff) {
        return Vec::new();
    }

    let id = (u16::from(b[2]) << 8) | u16::from(b[1]);
    let version = b[3];

    let mut is_power = false;
    let mut is_energy = false;
    let mut current = 0u16;
    let mut voltage = 0u16;
    let mut power = 0u16;
    let mut energy_kwh = 0u32;

    match msg_len {
        13 => {
            is_power = true;
            current = (u16::from(b[8]) << 8) | u16::from(b[7]);
            voltage = (u16::from(b[10]) << 8) | u16::from(b[9]);
            power = (u16::from(b[12]) << 8) | u16::from(b[11]);
        }
        14 => {
            is_energy = true;
            energy_kwh = (u32::from(b[8]) << 16) | (u32::from(b[7]) << 8) | u32::from(b[6]);
        }
        17 => {
            is_power = true;
            current = (u16::from(b[12]) << 8) | u16::from(b[11]);
            voltage = (u16::from(b[14]) << 8) | u16::from(b[13]);
            power = (u16::from(b[16]) << 8) | u16::from(b[15]);
        }
        18 => {
            is_energy = true;
            energy_kwh = (u32::from(b[12]) << 16) | (u32::from(b[11]) << 8) | u32::from(b[10]);
        }
        _ => return Vec::new(),
    }

    let mut d = make("Revolt-ZX7717")
        .device(id.to_string())
        .extra("version", version.to_string());
    if is_power {
        d = d
            .reading(IsmQuantity::CurrentA, f64::from(current) * 0.001)
            .reading(IsmQuantity::VoltageV, f64::from(voltage) * 0.1)
            .reading(IsmQuantity::PowerW, f64::from(power) * 0.1);
    }
    if is_energy {
        d = d.reading(IsmQuantity::EnergyKwh, f64::from(energy_kwh) * 0.01);
    }
    vec![d.extra("mic", "CHECKSUM").raw(&b)]
}

// ---------------------------------------------------------------------------
// scmplus.c — Itron ERT Standard Consumption Message Plus
// ---------------------------------------------------------------------------
pub fn scmplus(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 128 {
        return Vec::new();
    }

    let Some(sync_index) = row.find_pattern(&[0x16, 0xA3, 0x1E], 24) else {
        return Vec::new();
    };
    if row.bits - sync_index < 128 {
        return Vec::new();
    }
    let b = get_bytes(row, sync_index, 16);

    let pkt_checksum = (u16::from(b[14]) << 8) | u16::from(b[15]);
    if crc16(0x1021, 0x0971, &b[2..14]) != pkt_checksum {
        return Vec::new();
    }

    let endpoint_id = (u32::from(b[4]) << 24)
        | (u32::from(b[5]) << 16)
        | (u32::from(b[6]) << 8)
        | u32::from(b[7]);
    let consumption_data = (u32::from(b[8]) << 24)
        | (u32::from(b[9]) << 16)
        | (u32::from(b[10]) << 8)
        | u32::from(b[11]);
    let physical_tamper = (u16::from(b[12]) << 8) | u16::from(b[13]);

    vec![make("SCMplus")
        .device(endpoint_id.to_string())
        .extra("ProtocolID", format!("0x{:02X}", b[2]))
        .extra("EndpointType", format!("0x{:02X}", b[3]))
        .extra("EndpointID", endpoint_id.to_string())
        .extra("Consumption", consumption_data.to_string())
        .extra("Tamper", format!("0x{physical_tamper:04X}"))
        .extra("PacketCRC", format!("0x{pkt_checksum:04X}"))
        .extra("MeterType", meter_type_name(b[3]))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// telldus_ft0385r.c — Telldus FT0385R weather station indoor unit
// ---------------------------------------------------------------------------
pub fn telldus_ft0385r(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 2] = [0x14, 0xe0]; // 9 bits

    if bb.rows.len() > 2 {
        return Vec::new();
    }
    let short0 = bb.rows.first().is_none_or(|r| r.bits < 296);
    let short1 = bb.rows.get(1).is_none_or(|r| r.bits < 296);
    if short0 && short1 {
        return Vec::new();
    }

    let mut found = None;
    for row in &bb.rows {
        let Some(pos) = row.find_pattern(&PREAMBLE, 9) else {
            continue;
        };
        let pos = pos + 8;
        if pos + 296 > row.bits {
            continue;
        }
        found = Some(get_bytes(row, pos, 37));
        break;
    }
    let Some(b) = found else {
        return Vec::new();
    };

    if crc8(0x31, 0xc0, &b) != 0 {
        return Vec::new();
    }

    let deg_msb = (b[2] & 0x04) >> 2;
    let gust_msb = (b[2] & 0x02) >> 1;
    let wind_msb = b[2] & 0x01;
    let wind = (u16::from(wind_msb) << 8) | u16::from(b[3]);
    let gust = (u16::from(gust_msb) << 8) | u16::from(b[4]);
    let wind_dir = (u16::from(deg_msb) << 8) | u16::from(b[5]);
    let rain_tot = (u16::from(b[20]) << 8) | u16::from(b[21]);
    let temp2_msb = (b[24] & 0xf0) >> 4;
    let temp_raw = (u16::from(b[24] & 0x0f) << 8) | u16::from(b[25]);
    let humidity = b[26];
    let temp2_raw = (u16::from(temp2_msb) << 8) | u16::from(b[27]);
    let humidity2 = b[28];
    let pressure = (u16::from(b[29]) << 8) | u16::from(b[30]);

    let temp_f = (f64::from(temp_raw) - 400.0) * 0.1;
    let temp2_f = (f64::from(temp2_raw) - 400.0) * 0.1;

    let mut d = make("Telldus-FT0385R");
    if temp_raw != 0x7fb {
        d = d
            .reading(IsmQuantity::TempC, f_to_c(temp_f))
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .reading(IsmQuantity::TempC, f_to_c(temp2_f))
            .reading(IsmQuantity::HumidityPct, f64::from(humidity2))
            .reading(IsmQuantity::PressureHpa, f64::from(pressure) * 0.1)
            .reading(IsmQuantity::RainMm, f64::from(rain_tot) * 0.1)
            .reading(IsmQuantity::WindDirDeg, f64::from(wind_dir))
            .reading(IsmQuantity::WindAvgMs, f64::from(wind) * 0.1)
            .reading(IsmQuantity::WindGustMs, f64::from(gust) * 0.1);
    } else {
        // No outdoor data.
        d = d
            .reading(IsmQuantity::TempC, f_to_c(temp2_f))
            .reading(IsmQuantity::HumidityPct, f64::from(humidity2))
            .reading(IsmQuantity::PressureHpa, f64::from(pressure) * 0.1);
    }

    vec![d.extra("mic", "CRC").raw(&b)]
}

// ---------------------------------------------------------------------------
// ttx201.c — Emos TTX201 / IROX ETS69 temperature sensor
// ---------------------------------------------------------------------------
const TTX201_PAD_BITS: usize = 2;

fn ttx201_decode(row: &BitRow) -> Option<Decoded> {
    if row.bits != 50 && row.bits != 54 {
        return None;
    }

    // LLKKKKKK IIIIIIII S???BCCC ?XXXTTTT TTTTTTTT MMMMMMMM JJJJ, padded to 56.
    let b = row.extract(TTX201_PAD_BITS, 56);

    let chk = b[0] & 0x3f;
    let sum = add_nibbles(&b[1..6]);
    let data_type = (b[2] & 0x70) >> 4;

    // Reduce false positives.
    if sum == 0 {
        return None;
    }
    if u32::from(chk) != (sum & 0x3f) {
        return None;
    }

    if data_type == 0x05 {
        let cest = b[1] & 0x80;
        let year = b[1] & 0x7f;
        let month = b[2] & 0x0f;
        let day = (b[3] & 0xf8) >> 3;
        let hour = ((b[3] & 0x07) << 2) | ((b[4] & 0xc0) >> 6);
        let minute = b[4] & 0x3f;
        let second = (b[5] & 0x7e) >> 1;
        let clock = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02} {}",
            u16::from(year) + 2000,
            month,
            day,
            hour,
            minute,
            second,
            if cest != 0 { "CEST" } else { "CET" }
        );
        Some(
            make("Emos-TTX201")
                .extra("radio_clock", clock)
                .extra("mic", "CHECKSUM")
                .raw(&b),
        )
    } else {
        let device_id = b[1];
        let battery_low = (b[2] & 0x08) != 0;
        let channel = (b[2] & 0x07) + 1;
        let temperature = (((u16::from(b[3] & 0x0f)) << 12) | (u16::from(b[4]) << 4)) as i16;
        let temperature_c = f64::from(temperature >> 4) * 0.1;

        Some(
            make("Emos-TTX201")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(!battery_low))
                .reading(IsmQuantity::TempC, temperature_c)
                .extra("mic", "CHECKSUM")
                .raw(&b),
        )
    }
}

pub fn ttx201(bb: &BitBuffer) -> Vec<Decoded> {
    // The device sends 2 to 10 rows, one packet each.
    if !(2..=10).contains(&bb.rows.len()) {
        return Vec::new();
    }
    for row in &bb.rows {
        if let Some(d) = ttx201_decode(row) {
            return vec![d];
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// vivint.c — Vivint V-DW21R-345 / V-DW11-345 door and window sensors
// ---------------------------------------------------------------------------
pub fn vivint(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let mut row = bb.rows[0].clone();
    row.invert();

    let Some(pos) = row.find_pattern(&[0xff, 0xe0], 12) else {
        return Vec::new();
    };
    let pos = pos + 12;
    if row.bits.saturating_sub(pos) < 80 {
        return Vec::new();
    }
    let mut b = row.extract(pos, 80);

    let event_type = b[0];
    let counter = (u16::from(b[1]) << 8) | u16::from(b[2]);
    let flags = b[3];
    let id = (u32::from(b[4]) << 24)
        | (u32::from(b[5]) << 16)
        | (u32::from(b[6]) << 8)
        | u32::from(b[7]);
    let crc = (u16::from(b[8]) << 8) | u16::from(b[9]);

    if id == 0 || id == 0xffff_ffff {
        return Vec::new();
    }

    let crc_valid = if event_type == 0xd0 {
        crc16(0x8050, 0, &b[..8]) == crc
    } else {
        let b8_full = b[8];
        b[8] &= 0xF0;
        let crc_full = crc16(0x8050, 0, &b[..9]);
        b[8] = b8_full;
        let check12 = crc_full >> 4;
        let stored12 = (u16::from(b8_full & 0x0f) << 8) | u16::from(b[9]);
        check12 == stored12
    };
    if !crc_valid {
        return Vec::new();
    }

    let id_str = format!("{:04}-{:07}", (id >> 20) & 0xfff, id & 0xfffff);

    // Without a per-device keystream seed the status byte cannot be decrypted,
    // so the payload is reported raw (upstream's no-seed path).
    vec![make("Vivint-Security")
        .device(id_str)
        .extra("counter", format!("{counter:04x}"))
        .extra("flags", format!("{flags:02x}"))
        .extra("event_type", format!("{event_type:02x}"))
        .extra("data", hex_compact(&b[..10]))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------
pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::manchester(500.0, 2400.0)
            },
            ambient_weather,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::manchester(500.0, 1200.0)
            },
            cotech_36_7959,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::manchester(500.0, 1200.0)
            },
            cotech_ft0203,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 7.5,
                ..OokSpec::manchester(30.0, 20000.0)
            },
            ert_idm,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 7.5,
                ..OokSpec::manchester(30.0, 20000.0)
            },
            ert_netidm,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 7.5,
                ..OokSpec::manchester(30.0, 64.0)
            },
            ert_scm,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 65.0,
                ..OokSpec::manchester(260.0, 3000.0)
            },
            esa_energy,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 7.5,
                ..OokSpec::manchester(30.0, 100.0)
            },
            ibis_beacon,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 57.5,
                ..OokSpec::manchester(230.0, 4000.0)
            },
            maverick_et73x,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 77.5,
                ..OokSpec::manchester(310.0, 900.0)
            },
            revolt_zx7717,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 7.5,
                ..OokSpec::manchester(30.0, 64.0)
            },
            scmplus,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::manchester(500.0, 2400.0)
            },
            telldus_ft0385r,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::manchester(510.0, 1700.0)
            },
            ttx201,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 37.5,
                ..OokSpec::manchester(150.0, 300.0)
            },
            vivint,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(bytes: &[u8], bits: usize) -> BitRow {
        BitRow {
            bytes: bytes.to_vec(),
            bits,
        }
    }

    #[test]
    fn ambient_weather_checks_the_lfsr_digest_and_reports_celsius() {
        // Frame layout: b[0] = 0x45 (model), id, flags/temp-high, temp-low,
        // humidity, mic. The 12-bit preamble 0x0145 overlaps that first byte;
        // the decoder reads the frame eight bits into the pattern.
        let id = 0x42u8;
        let temp_raw = 600u16; // (600 - 400) * 0.1 = 20.0 F
        let b2 = 0x10 | ((temp_raw >> 8) as u8 & 0x0f); // channel 2, battery ok
        let b3 = (temp_raw & 0xff) as u8;
        let humidity = 55u8;
        let mut frame = [0x45u8, id, b2, b3, humidity, 0];
        frame[5] = lfsr_digest8(&frame[..5], 0x98, 0x3e) ^ 0x64;

        // Row: 0x01 + the frame, so the pattern 0x0145 sits at bit 0 and the
        // frame starts at bit 8.
        let mut bytes = vec![0x01u8];
        bytes.extend_from_slice(&frame);
        let bits = bytes.len() * 8;

        let bb = BitBuffer {
            rows: vec![row(&bytes, bits)],
        };
        let out = ambient_weather(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "66");
        assert_eq!(out[0].readings[0].quantity, IsmQuantity::TempC);
        assert!((out[0].readings[0].value - f_to_c(20.0)).abs() < 1e-9);
        assert_eq!(out[0].readings[1].value, 55.0);
    }

    #[test]
    fn ert_scm_accepts_only_a_matching_crc() {
        let mut b = [0u8; 12];
        b[2] = 0x12;
        b[3] = 0xac; // physical tamper 2, ert type 0xb, encoder tamper 0
        b[4] = 0x01;
        b[7] = 0x02;
        b[8] = 0x03;
        b[9] = 0x04;
        let crc = crc16(0x6F63, 0, &b[2..10]);
        b[10..12].copy_from_slice(&crc.to_be_bytes());

        let bb = BitBuffer {
            rows: vec![row(&b, 96)],
        };
        let out = ert_scm(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("ERT-SCM"));
        assert!(out[0]
            .extra
            .iter()
            .any(|(k, v)| k == "ert_type" && v == "11"));

        let mut bad = b;
        bad[10] ^= 1;
        let bb = BitBuffer {
            rows: vec![row(&bad, 96)],
        };
        assert!(ert_scm(&bb).is_empty());
    }

    #[test]
    fn maverick_needs_the_manchester_preamble_and_half_bit_length() {
        // All-zero chips: valid length, wrong preamble.
        let bb = BitBuffer {
            rows: vec![row(&[0u8; 13], 104)],
        };
        assert!(maverick_et73x(&bb).is_empty());
    }
}
