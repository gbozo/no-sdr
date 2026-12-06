//! Batch 32 of the native rtl_433 device port.
//!
//! These are the `ant_antplus` … `forever_young_rth11` FSK decoders from the
//! upstream device list. Every device in this batch uses an `FSK_PULSE_*`
//! modulation (PCM, or Manchester for the Elsner handset), so each callback
//! works on the pulse-sliced rows and the registry entries are `fsk_pulse`.
//! The section comments name the upstream file.
//!
//! `SKIPPED: none`.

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

/// `%02x`-concatenated bytes, the way the decoders report an `extra` blob.
fn hex_join(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

/// Convert a Fahrenheit reading to the report's Celsius unit.
fn f_to_c(temp_f: f64) -> f64 {
    (temp_f - 32.0) / 1.8
}

/// `baylan_um1.c`'s BCD digit check.
fn bcd_le_valid(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| (b & 0x0f) <= 9 && (b >> 4) <= 9)
}

/// `baylan_um1.c`'s little-endian BCD decode (low byte first).
fn bcd_le_decode(bytes: &[u8]) -> u32 {
    let mut value = 0u32;
    for &b in bytes.iter().rev() {
        value = value * 100 + u32::from(b >> 4) * 10 + u32::from(b & 0x0f);
    }
    value
}

/// rtl_433's `ccitt_whitening`: byte-wise CCITT LFSR whitening, key init 0x1ff.
fn ccitt_whitening(buffer: &mut [u8]) {
    let mut key_msb = 0x01u8;
    let mut key_lsb = 0xffu8;
    for byte in buffer.iter_mut() {
        *byte ^= reverse8(key_lsb);
        for _ in 0..8 {
            let key_msb_previous = key_msb;
            key_msb = (key_lsb & 0x01) ^ ((key_lsb >> 5) & 0x01);
            key_lsb = ((key_msb_previous << 7) & 0x80) | ((key_lsb >> 1) & 0xff);
        }
    }
}

/// rtl_433's `ibm_whitening`: bit-wise IBM LFSR whitening, key init 0x1ff.
fn ibm_whitening(buffer: &mut [u8]) {
    let mut key_msb = 0x01u8;
    let mut key_lsb = 0xffu8;
    for byte in buffer.iter_mut() {
        *byte ^= key_lsb;
        for _ in 0..8 {
            let key_msb_previous = key_msb;
            key_msb = (key_lsb & 0x01) ^ ((key_lsb >> 5) & 0x01);
            key_lsb = ((key_lsb >> 1) & 0xff) | ((key_msb_previous << 7) & 0x80);
        }
    }
}

// ---------------------------------------------------------------------------
// ant_antplus.c — ANT and ANT+ devices (2.4 GHz, 1 Mbps GFSK)
// ---------------------------------------------------------------------------
pub fn ant_antplus(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    // ANT messages are shorter than 150 us, i.e. ~140 bits at 1 Mbps.
    if row.bits < 120 || row.bits > 200 {
        return Vec::new();
    }

    let Some(start) = row.find_pattern(&[0xaa], 8) else {
        return Vec::new();
    };
    let bit_offset = start + 8;
    if bit_offset + 17 * 8 > row.bits {
        return Vec::new();
    }

    // The preamble is 0xaa or 0x55 depending on the first payload bit; the CRC
    // selects which of the two shifted extracts is the real packet.
    let mut b = get_bytes(row, bit_offset, 17);
    if crc16(0x1021, 0xffff, &b) != 0 {
        b = get_bytes(row, bit_offset + 1, 17);
        if crc16(0x1021, 0xffff, &b) != 0 {
            return Vec::new();
        }
    }

    let net_key = (u16::from(b[1]) << 8) | u16::from(b[0]);
    let id = (u16::from(b[3]) << 8) | u16::from(b[2]);
    let device_type = b[4];
    let tx_type = b[5];
    let network = if net_key == 0xc5a6 { "ANT+" } else { "ANT" };
    let payload = (7..15)
        .map(|i| format!("{:02x}", b[i]))
        .collect::<Vec<_>>()
        .join(" ");

    vec![make("Garmin-ANT")
        .device(format!("0x{id:04x}"))
        .extra("network", network)
        .extra("channel", format!("0x{net_key:04x}"))
        .extra("device_type", device_type.to_string())
        .extra("tx_type", tx_type.to_string())
        .extra("payload", payload)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// baylan_um1.c — Baylan water meter with UM-1 RF module
// ---------------------------------------------------------------------------
pub fn baylan_um1(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 5] = [0xaa, 0xd3, 0x91, 0xd3, 0x91];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(start) = row.find_pattern(&PREAMBLE, 40) else {
        return Vec::new();
    };
    let pos = start + 40;
    if pos + 10 * 8 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 10);

    let crc = crc16(0x8005, 0xffff, &b[..8]);
    if crc != ((u16::from(b[8]) << 8) | u16::from(b[9])) {
        return Vec::new();
    }

    if !bcd_le_valid(&b[..8]) {
        return Vec::new();
    }

    let id = bcd_le_decode(&b[0..4]);
    let volume = bcd_le_decode(&b[4..8]);

    vec![make("Baylan-UM1")
        .device(format!("{id:08}"))
        .extra("volume_m3", format!("{:.1}", f64::from(volume) * 0.1))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// bresser_garden.c — Bresser SmartHome Garden (Baldr Homgar, RainPoint)
// ---------------------------------------------------------------------------
fn garden_model(model_id: u32) -> &'static str {
    match model_id {
        0x47 => "Bresser-SoilMoisture",
        0x1f => "Bresser-WaterTimer",
        0x01 => "Bresser-Gateway",
        _ => "Bresser-Garden",
    }
}

fn garden_trigger_text(trigger: u8) -> String {
    format!("{trigger:02x}")
}

pub fn bresser_garden(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xf3, 0xe9, 0x10, 0x5e, 0x51];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let msg_len = row.bits;

    // The Soil Moisture Sensor prepends a long wake-up preamble (~1250 bits).
    if msg_len > 2000 {
        return Vec::new();
    }

    let Some(start) = row.find_pattern(&PREAMBLE, 48) else {
        return Vec::new();
    };
    let offset = start + 48;

    // Guard after skipping the preamble: a full 33-byte frame must follow.
    if msg_len.saturating_sub(offset) < 33 * 8 {
        return Vec::new();
    }

    let b = get_bytes(row, offset, 33);

    if crc16(0x1021, 0xd636, &b) != 0 {
        return Vec::new();
    }

    let target_id = (u32::from(b[3]) << 24)
        | (u32::from(b[2]) << 16)
        | (u32::from(b[1]) << 8)
        | u32::from(b[0]);
    let source_id = (u32::from(b[7]) << 24)
        | (u32::from(b[6]) << 16)
        | (u32::from(b[5]) << 8)
        | u32::from(b[4]);
    let counter = b[8];
    let msg_type = b[9];
    let msg_length = usize::from(b[10]);
    let acknowledgement = msg_type >> 7;
    let model = garden_model(source_id >> 24);

    // The payload runs b[11]..b[30]; the last two of the fixed 33 bytes are the
    // CRC, so a declared length above 20 cannot be real.
    if msg_length > 20 {
        return Vec::new();
    }
    let msg_hex = hex_join(&b[11..11 + msg_length]);

    // 0x01 Init/Pairing announce.
    if msg_type == 0x01 && (msg_length == 0x07 || msg_length == 0x08) {
        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Init Pairing")
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("device_type", b[11].to_string())
            .extra("firmware", b[17].to_string())
            .extra("msg_type", format!("{msg_type:X}"))
            .extra("msg_length", format!("{msg_length:02X}"))
            .extra("msg", msg_hex)
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x81 len-16 Pairing ack.
    if msg_type == 0x81 && msg_length == 0x10 {
        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Pairing ack")
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("acknowledgement", acknowledgement.to_string())
            .extra("msg_type", format!("{msg_type:X}"))
            .extra("msg_length", format!("{msg_length:02X}"))
            .extra("msg", msg_hex)
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x03 direct soil -> base telemetry.
    if msg_type == 0x03 && msg_length == 0x07 {
        let device_type = b[11];
        let battery_low = (b[12] & 0x10) >> 4;
        let battery_level = b[12] & 0x0f;
        let moisture = b[14];
        let temperature_f = f64::from(i16::from_le_bytes([b[16], b[17]])) * 0.1;

        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Soil telemetry")
            .extra("device_type", device_type.to_string())
            .extra("station_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("temperature_F", format!("{temperature_f:.1}"))
            .reading(IsmQuantity::TempC, f_to_c(temperature_f))
            .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
            .extra("moisture", moisture.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .extra("battery_level", battery_level.to_string())
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x83/0x84/0x89/0x8a empty acknowledgements.
    if matches!(msg_type, 0x83 | 0x84 | 0x89 | 0x8a) && msg_length == 0x01 {
        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Acknowledgement")
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("acknowledgement", acknowledgement.to_string())
            .extra("msg_type", format!("{msg_type:X}"))
            .extra("msg_length", format!("{msg_length:02X}"))
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x0a Water Timer -> gateway, relayed soil reading.
    if msg_type == 0x0a && msg_length == 0x09 {
        let device_type = b[11];
        let sensor_number = b[12];
        let soil_rssi = b[13];
        let battery_low = (b[14] & 0x10) >> 4;
        let battery_level = b[14] & 0x0f;
        let moisture = b[16];
        let temperature_f = f64::from(i16::from_le_bytes([b[18], b[19]])) * 0.1;

        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Relay telemetry")
            .extra("device_type", device_type.to_string())
            .extra("sensor_number", sensor_number.to_string())
            .extra("station_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("temperature_F", format!("{temperature_f:.1}"))
            .reading(IsmQuantity::TempC, f_to_c(temperature_f))
            .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
            .extra("moisture", moisture.to_string())
            .extra("soil_rssi", soil_rssi.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .extra("battery_level", battery_level.to_string())
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x09 soil sensor -> Water Timer telemetry.
    if msg_type == 0x09 && msg_length == 0x09 {
        let device_type = b[11];
        let sensor_number = b[12];
        let battery_low = (b[14] & 0x10) >> 4;
        let battery_level = b[14] & 0x0f;
        let moisture = b[16];
        let temperature_f = f64::from(i16::from_le_bytes([b[18], b[19]])) * 0.1;

        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Soil telemetry")
            .extra("device_type", device_type.to_string())
            .extra("sensor_number", sensor_number.to_string())
            .extra("station_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("temperature_F", format!("{temperature_f:.1}"))
            .reading(IsmQuantity::TempC, f_to_c(temperature_f))
            .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
            .extra("moisture", moisture.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .extra("battery_level", battery_level.to_string())
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x04 Water Timer watering event.
    if msg_type == 0x04 && msg_length == 0x0e {
        let sensor_number = b[11];
        let programme = (u16::from(b[14]) << 8) | u16::from(b[15]);
        let cycle_counter = u16::from(b[16]) | (u16::from(b[17]) << 8);
        let trigger = b[18];
        let water_usage = u16::from(b[19]) | (u16::from(b[20]) << 8);
        let duration_s = u16::from(b[23]) | (u16::from(b[24]) << 8);

        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Watering")
            .extra("sensor_number", sensor_number.to_string())
            .extra("station_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("programme", format!("{programme:04x}"))
            .extra("cycle_counter", cycle_counter.to_string())
            .extra("trigger", garden_trigger_text(trigger))
            .extra(
                "water_usage_l",
                format!("{:.1}", f64::from(water_usage) * 0.1),
            )
            .extra("duration_s", duration_s.to_string())
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x85 schedule/duration config (base -> Water Timer).
    if msg_type == 0x85 && msg_length == 0x0f {
        let default_duration_s = u16::from(b[12]) | (u16::from(b[13]) << 8);
        let mist_run_s = u16::from(b[14]) | (u16::from(b[15]) << 8);
        let mist_interval_s = u16::from(b[16]) | (u16::from(b[17]) << 8);
        let sensor_number = b[18];
        let stop_moisture = b[19];
        let unknown = b[22];
        let flow_rate = b[24] as i8;

        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Schedule config")
            .extra("target_id", target_id.to_string())
            .extra("sensor_number", sensor_number.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("default_duration_s", default_duration_s.to_string())
            .extra("mist_run_s", mist_run_s.to_string())
            .extra("mist_interval_s", mist_interval_s.to_string())
            .extra("stop_moisture", stop_moisture.to_string())
            .extra("flow_rate", flow_rate.to_string())
            .extra("unknown", format!("{unknown:02x}"))
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x20 config-change counter (and RF channel change).
    if msg_type == 0x20 && (msg_length == 0x02 || msg_length == 0x03) {
        let has_channel = msg_length == 0x03 && b[12] == 0x04;

        let mut d = make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Config change")
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("config_counter", b[11].to_string());
        if has_channel {
            d = d.extra("rf_channel", b[13].to_string());
        }
        return vec![d.extra("mic", "CRC").raw(&b)];
    }

    // 0x86 schedule table: 1-byte header, then one 7-byte record per plan.
    if msg_type == 0x86 && (msg_length == 0x08 || msg_length == 0x0f) {
        let n_plans = (msg_length - 1) / 7;
        let mut d = make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Schedule")
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("more_parts", bool_int(b[11] != 0))
            .extra("msg_type", format!("{msg_type:02X}"));

        // A 33-byte frame holds at most 2 records behind the header.
        for p in 0..n_plans.min(2) {
            if 12 + p * 7 + 6 >= b.len() {
                break;
            }
            let r = &b[12 + p * 7..12 + p * 7 + 7];
            let enabled = r[0] & 0x80 != 0;
            let weekday_mask = r[0] & 0x7f;
            let minute = r[1] & 0x3f;
            let hour = ((r[2] & 0x07) << 2) | (r[1] >> 6);
            let mode = usize::from((r[2] >> 3) & 0x07);
            let duration_s = u16::from(r[3]) | (u16::from(r[4]) << 8);
            let water_dl = u16::from(r[5]) | (u16::from(r[6]) << 8);
            let irrigation = if r[2] & 0x80 != 0 {
                "misting"
            } else {
                "normal"
            };
            let day_mode = match mode {
                1 => "every day",
                2 => "odd days",
                3 => "even days",
                4 => "weekly",
                _ => "unknown",
            };
            let idx = p + 1;

            d = d
                .extra(&format!("plan_{idx}_enabled"), bool_int(enabled))
                .extra(&format!("plan_{idx}_irrigation"), irrigation)
                .extra(&format!("plan_{idx}_start_hour"), hour.to_string())
                .extra(&format!("plan_{idx}_start_minute"), minute.to_string())
                .extra(&format!("plan_{idx}_day_mode"), day_mode)
                .extra(
                    &format!("plan_{idx}_weekday_mask"),
                    format!("{weekday_mask:02x}"),
                )
                .extra(&format!("plan_{idx}_duration_s"), duration_s.to_string())
                .extra(
                    &format!("plan_{idx}_water_limit_l"),
                    format!("{:.1}", f64::from(water_dl) / 10.0),
                );
        }

        return vec![d.extra("mic", "CRC").raw(&b)];
    }

    // 0x21 run command / heartbeat.
    if msg_type == 0x21 && msg_length >= 0x03 {
        let variant = b[12];
        let mode = b[13];
        let mut duration_s = if msg_length >= 0x04 {
            u16::from(b[14])
        } else {
            0
        };
        if msg_length >= 0x05 {
            duration_s |= u16::from(b[15]) << 8;
        }
        let is_run = variant == 0x02;
        let status = if !is_run {
            "Heartbeat"
        } else if mode == 0 {
            "Run stop"
        } else {
            "Run start"
        };

        let mut d = make(model)
            .device(source_id.to_string())
            .extra("msg_name", status)
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"));
        if is_run {
            d = d.extra("mode", mode.to_string());
        }
        if is_run && msg_length >= 0x04 {
            d = d.extra("duration_s", duration_s.to_string());
        }
        if !is_run && msg_length >= 0x04 {
            d = d.extra("heartbeat_interval_s", duration_s.to_string());
        }
        return vec![d.extra("msg", msg_hex).extra("mic", "CRC").raw(&b)];
    }

    // 0xa0/0xa1 Water Timer replies to the gateway's control frames.
    if msg_type == 0xa1 || msg_type == 0xa0 {
        let has_run = msg_type == 0xa1
            && msg_length >= 0x0d
            && b[13] == 0x9f
            && b[18] == 0x81
            && b[21] == 0xad;
        let trigger = if has_run { b[12] } else { 0 };
        let water_usage = if has_run {
            u16::from(b[14]) | (u16::from(b[15]) << 8)
        } else {
            0
        };
        let remaining_s = if has_run {
            u16::from(b[19]) | (u16::from(b[20]) << 8)
        } else {
            0
        };
        let duration_s = if has_run {
            u16::from(b[22]) | (u16::from(b[23]) << 8)
        } else {
            0
        };
        let status = if msg_type == 0xa0 {
            "Acknowledgement"
        } else if has_run {
            "Run response"
        } else {
            "Beacon"
        };

        let mut d = make(model)
            .device(source_id.to_string())
            .extra("msg_name", status)
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"));
        if has_run {
            d = d
                .extra("trigger", garden_trigger_text(trigger))
                .extra("duration_s", duration_s.to_string())
                .extra("remaining_s", remaining_s.to_string())
                .extra(
                    "water_usage_l",
                    format!("{:.1}", f64::from(water_usage) * 0.1),
                );
        }
        return vec![d
            .extra("acknowledgement", acknowledgement.to_string())
            .extra("msg", msg_hex)
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x82 gateway reply to the 0x02 status request.
    if msg_type == 0x82 && msg_length >= 0x02 {
        let config_counter = b[12];
        let gateway_time = if msg_length >= 0x05 {
            u32::from(b[13]) | (u32::from(b[14]) << 8) | (u32::from(b[15]) << 16)
        } else {
            0
        };

        let mut d = make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Status response")
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("config_counter", config_counter.to_string());
        if msg_length >= 0x05 {
            d = d.extra("gateway_time", gateway_time.to_string());
        }
        return vec![d.extra("msg", msg_hex).extra("mic", "CRC").raw(&b)];
    }

    // 0x88 gateway reply to the 0x08 moisture request.
    if msg_type == 0x88 && msg_length >= 0x03 {
        let moisture = b[13];

        return vec![make(model)
            .device(source_id.to_string())
            .extra("msg_name", "Moisture response")
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
            .extra("moisture", moisture.to_string())
            .extra("msg", msg_hex)
            .extra("mic", "CRC")
            .raw(&b)];
    }

    // 0x02/0x05/0x06/0x08 Water Timer polls.
    if matches!(msg_type, 0x02 | 0x05 | 0x06 | 0x08) {
        let status = match msg_type {
            0x02 => "Status report",
            0x05 => "Config request",
            0x08 => "Moisture request",
            _ => "Schedule request",
        };
        let has_run = msg_type == 0x02 && msg_length >= 0x0f && b[20] == 0x81 && b[23] == 0xad;
        let trigger = if has_run { b[14] } else { 0 };
        let water_usage = if has_run {
            u16::from(b[16]) | (u16::from(b[17]) << 8)
        } else {
            0
        };
        let remaining_s = if has_run {
            u16::from(b[21]) | (u16::from(b[22]) << 8)
        } else {
            0
        };
        let duration_s = if has_run {
            u16::from(b[24]) | (u16::from(b[25]) << 8)
        } else {
            0
        };

        let mut d = make(model)
            .device(source_id.to_string())
            .extra("msg_name", status)
            .extra("target_id", target_id.to_string())
            .extra("msg_counter", counter.to_string())
            .extra("msg_type", format!("{msg_type:02X}"))
            .extra("msg_length", format!("{msg_length:02X}"));
        if has_run {
            d = d
                .extra("trigger", garden_trigger_text(trigger))
                .extra("duration_s", duration_s.to_string())
                .extra("remaining_s", remaining_s.to_string())
                .extra(
                    "water_usage_l",
                    format!("{:.1}", f64::from(water_usage) * 0.1),
                );
        }
        return vec![d.extra("msg", msg_hex).extra("mic", "CRC").raw(&b)];
    }

    // Any not-yet-decoded control frame, emitted with its raw sub-message.
    vec![make(model)
        .device(source_id.to_string())
        .extra("msg_name", "Unknown msg")
        .extra("target_id", target_id.to_string())
        .extra("msg_counter", counter.to_string())
        .extra("acknowledgement", acknowledgement.to_string())
        .extra("msg_type", format!("{msg_type:02X}"))
        .extra("msg_length", format!("{msg_length:02X}"))
        .extra("msg", msg_hex)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// bresser_lightning.c — Bresser lightning sensor (PN 7009976)
// ---------------------------------------------------------------------------
pub fn bresser_lightning(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0x2d, 0xd4];
    const SENSOR_TYPE_LIGHTNING: u8 = 9;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 112 || row.bits > 440 {
        return Vec::new();
    }

    let Some(start) = row.find_pattern(&PREAMBLE, 32) else {
        return Vec::new();
    };
    let start = start + 32;

    let len = row.bits - start;
    if len < 10 * 8 {
        return Vec::new();
    }

    let mut msg = get_bytes(row, start, 10);

    let s_type = msg[6] >> 4;
    let chan = msg[6] & 0x07;
    let battery_low = (msg[5] & 0x08) >> 3;
    let nstartup = (msg[6] & 0x08) >> 3;

    // Data de-whitening.
    for byte in msg.iter_mut() {
        *byte ^= 0xaa;
    }

    // LFSR-16 digest, generator 0x8810 key 0xabf9 with a final xor 0x899e.
    let chk = (u16::from(msg[0]) << 8) | u16::from(msg[1]);
    let digest = lfsr_digest16(&msg[2..10], 0x8810, 0xabf9);
    if (chk ^ digest) != 0x899e {
        return Vec::new();
    }

    let sensor_id = (u16::from(msg[2]) << 8) | u16::from(msg[3]);
    let distance_km = msg[7];
    // Counter is BCD, with the most significant digit counting up to 15.
    let count =
        u32::from(msg[4] >> 4) * 100 + u32::from(msg[4] & 0xf) * 10 + u32::from(msg[5] >> 4);
    let unknown1 = (u16::from(msg[5] & 0x0f) << 8) | u16::from(msg[6]);
    let unknown2 = (u16::from(msg[8]) << 8) | u16::from(msg[9]);

    if s_type != SENSOR_TYPE_LIGHTNING || chan != 0 {
        return Vec::new();
    }

    let mut d = make("Bresser-Lightning")
        .device(format!("{sensor_id:08x}"))
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::LightningKm, f64::from(distance_km))
        .extra("storm_dist_km", distance_km.to_string())
        .reading(IsmQuantity::StrikeCount, f64::from(count))
        .extra("strike_count", count.to_string())
        .extra("unknown1", format!("{unknown1:03x}"))
        .extra("unknown2", format!("{unknown2:04x}"));
    if nstartup == 0 {
        d = d.extra("startup", "1");
    }
    vec![d.extra("mic", "CRC").raw(&msg)]
}

// ---------------------------------------------------------------------------
// ctt_life_power_hybrid.c — CTT LifeTag/PowerTag/HybridTag
// ---------------------------------------------------------------------------
const MOTUS_CODE: [u8; 32] = [
    0x00, 0x07, 0x19, 0x1e, 0x2a, 0x2d, 0x33, 0x34, 0x4b, 0x4c, 0x52, 0x55, 0x61, 0x66, 0x78, 0x7f,
    0x80, 0x87, 0x99, 0x9e, 0xaa, 0xad, 0xb3, 0xb4, 0xcb, 0xcc, 0xd2, 0xd5, 0xe1, 0xe6, 0xf8, 0xff,
];

pub fn ctt_life_power_hybrid(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 2] = [0xd3, 0x91];
    const MIN_BITS: usize = 56;

    let mut out = Vec::new();
    for row in &bb.rows {
        if row.bits < MIN_BITS {
            continue;
        }
        let Some(sync_pos) = row.find_pattern(&SYNC, 16) else {
            continue;
        };
        // ID (4 B) + CRC (1 B) must follow the sync.
        if sync_pos + 16 + 40 > row.bits {
            continue;
        }

        let payload = get_bytes(row, sync_pos + 16, 5);

        // SMBus CRC-8 over the 4 encoded ID bytes.
        if crc8(0x07, 0x00, &payload[..4]) != payload[4] {
            continue;
        }

        let id = (u32::from(payload[0]) << 24)
            | (u32::from(payload[1]) << 16)
            | (u32::from(payload[2]) << 8)
            | u32::from(payload[3]);
        let motus_tag = payload[..4].iter().all(|b| MOTUS_CODE.contains(b));

        out.push(
            make("CTT-Tag")
                .device(format!("0x{id:08X}"))
                .extra("valid_motus", bool_int(motus_tag))
                .extra("mic", "CRC")
                .raw(&payload),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// deltadore_x3d.c — DeltaDore X3D devices
// ---------------------------------------------------------------------------
pub fn deltadore_x3d(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xaa, 0x81, 0x69, 0x96, 0x7e];
    const HEADER_FLAG_NO_PAYLOAD: u8 = 0x20;
    const HEADER_FLAG3_EMPTY_BYTE: u8 = 0x01;
    const HEADER_FLAG3_TEMP: u8 = 0x08;
    const MSGTYPE_STANDARD: u8 = 0x01;
    const STANDARD_PAYLOAD_LEN: usize = 12;
    const MAX_PKT_LEN: usize = 64;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(start) = row.find_pattern(&PREAMBLE, 48) else {
        return Vec::new();
    };
    let start_pos = start + 48;

    // preamble(4) + sync(4) + len(1) + data(1)
    if row.bits < 10 * 8 {
        return Vec::new();
    }

    let mut len_byte = get_byte(row, start_pos);
    ccitt_whitening(std::slice::from_mut(&mut len_byte));
    let len = usize::from(len_byte);

    if len < 2 || len > MAX_PKT_LEN {
        return Vec::new();
    }

    // The upstream parser works on a zeroed over-sized buffer, so bytes past
    // the declared length read as zero rather than panicking.
    let mut frame = [0u8; MAX_PKT_LEN + 1];
    let raw = get_bytes(row, start_pos, len);
    frame[..len].copy_from_slice(&raw);
    ccitt_whitening(&mut frame[..len]);

    let crc = crc16(0x1021, 0x0000, &frame[..len - 2]);
    let actual_crc = (u16::from(frame[len - 2]) << 8) | u16::from(frame[len - 1]);
    if actual_crc != crc {
        return Vec::new();
    }

    // Header starts after the length and the constant 0xff field.
    let mut p = 2usize;
    let number = frame[p];
    p += 1;
    let head_type = frame[p];
    p += 1;
    let header_flags = frame[p] & 0xe0;
    p += 1;
    let device_id =
        u32::from(frame[p]) | (u32::from(frame[p + 1]) << 8) | (u32::from(frame[p + 2]) << 16);
    p += 3;
    let network = frame[p];
    p += 1;
    p += 1; // unknown header flag 1
    let flags2 = frame[p];
    p += 1;
    let flags3 = frame[p];
    p += 1;

    let mut temp_type = 0u8;
    let mut temperature = 0i16;
    if flags3 == HEADER_FLAG3_EMPTY_BYTE {
        p += 1;
    } else if flags3 == HEADER_FLAG3_TEMP {
        temp_type = frame[p];
        p += 1;
        temperature = i16::from_le_bytes([frame[p], frame[p + 1]]);
        p += 2;
    }

    let message_id = u16::from_le_bytes([frame[p], frame[p + 1]]);
    p += 2;
    let _header_check = (u16::from(frame[p]) << 8) | u16::from(frame[p + 1]);
    p += 2;
    let bytes_read = p;

    if head_type == MSGTYPE_STANDARD
        && header_flags & HEADER_FLAG_NO_PAYLOAD == 0
        && len < bytes_read + STANDARD_PAYLOAD_LEN + 2
    {
        return Vec::new();
    }

    let class = match head_type {
        0x00 => "Sensor",
        0x01 => "Standard",
        0x02 => "Pairing",
        0x03 => "Beacon",
        _ => "Unknown",
    };
    let wnd_stat = match flags2 {
        0x01 => "Closed",
        0x41 => "Opened",
        _ => "",
    };
    let temp_type_str = match temp_type {
        0x00 => "indoor",
        0x01 => "outdoor",
        _ => "",
    };

    let mut d = make("DeltaDore-X3D")
        .device(device_id.to_string())
        .extra("network", network.to_string())
        .extra("subtype", class)
        .extra("msg_id", message_id.to_string())
        .extra("msg_no", number.to_string());

    if flags3 == HEADER_FLAG3_TEMP {
        d = d
            .reading(IsmQuantity::TempC, f64::from(temperature) / 100.0)
            .extra("temperature_type", temp_type_str);
    }

    if header_flags & HEADER_FLAG_NO_PAYLOAD != 0 {
        if !wnd_stat.is_empty() {
            d = d.extra("wnd_stat", wnd_stat);
        }
    } else if head_type == MSGTYPE_STANDARD {
        let mut q = bytes_read;
        let retry = frame[q];
        q += 1;
        let transfer = u16::from_le_bytes([frame[q], frame[q + 1]]);
        q += 2;
        let transfer_ack = u16::from_le_bytes([frame[q], frame[q + 1]]);
        q += 2;
        let target = u16::from_le_bytes([frame[q], frame[q + 1]]);
        q += 2;
        let action = frame[q];
        q += 1;
        let register_high = frame[q];
        q += 1;
        let register_low = frame[q];
        q += 1;
        let target_ack = u16::from_le_bytes([frame[q], frame[q + 1]]);
        q += 2;

        let raw_len = len.saturating_sub(q + 2);
        let raw_msg = hex_join(&frame[q..q + raw_len]);

        d = d
            .extra("retry", retry.to_string())
            .extra("transfer", transfer.to_string())
            .extra("transfer_ack", transfer_ack.to_string())
            .extra("target", target.to_string())
            .extra("target_ack", target_ack.to_string())
            .extra("action", action.to_string())
            .extra("register_high", register_high.to_string())
            .extra("register_low", register_low.to_string())
            .extra("raw_msg", raw_msg);
    }

    vec![d.extra("mic", "CRC").raw(&frame[..len])]
}

// ---------------------------------------------------------------------------
// elero.c — Elero bidirectional blinds/awning remote
// ---------------------------------------------------------------------------
const ELERO_NIBBLE_TABLE: [u8; 16] = [
    0x0a, 0x03, 0x01, 0x0c, 0x0d, 0x07, 0x0f, 0x06, 0x00, 0x08, 0x0b, 0x0e, 0x09, 0x02, 0x05, 0x04,
];

fn elero_decode_command(msg: &mut [u8; 8]) {
    for byte in msg.iter_mut() {
        let nh = ELERO_NIBBLE_TABLE[usize::from((*byte >> 4) & 0xf)];
        let nl = ELERO_NIBBLE_TABLE[usize::from(*byte & 0xf)];
        *byte = (nh << 4) | nl;
    }

    let mut key = 0xfeu8;
    for byte in msg.iter_mut().take(2) {
        let ln = byte.wrapping_sub(key) & 0x0f;
        let hn = (*byte & 0xf0).wrapping_sub(key & 0xf0);
        *byte = hn | ln;
        key = key.wrapping_sub(0x22);
    }

    let xor_b0 = msg[0];
    let xor_b1 = msg[1];
    for i in (0..8).step_by(2) {
        msg[i] ^= xor_b0;
        msg[i + 1] ^= xor_b1;
    }

    let mut key = 0xbau8;
    for byte in msg.iter_mut().skip(2) {
        let ln = byte.wrapping_sub(key) & 0x0f;
        let hn = (*byte & 0xf0).wrapping_sub(key & 0xf0);
        *byte = hn | ln;
        key = key.wrapping_sub(0x22);
    }
}

pub fn elero(bb: &BitBuffer) -> Vec<Decoded> {
    // Sync word 0xa723a723, but only the first 31 bits are sync; the payload
    // follows immediately.
    const SYNC: [u8; 4] = [0xa7, 0x23, 0xa7, 0x23];
    const SYNC_BITS: usize = 31;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(start) = row.find_pattern(&SYNC, SYNC_BITS) else {
        return Vec::new();
    };
    let start = start + SYNC_BITS;

    let avail_bits = row.bits.saturating_sub(start);
    if avail_bits < 8 {
        return Vec::new();
    }

    let mut frame = [0u8; 40];
    let avail_bytes = (avail_bits / 8).min(frame.len());
    let bytes = get_bytes(row, start, avail_bytes);
    frame[..avail_bytes].copy_from_slice(&bytes);
    ibm_whitening(&mut frame[..avail_bytes]);

    let length = usize::from(frame[0]);
    let total = length + 3; // len byte + length bytes + 2 byte CRC
    if total > frame.len() || avail_bytes < total {
        return Vec::new();
    }

    let crc_calc = crc16(0x8005, 0xffff, &frame[..total - 2]);
    let crc_recv = (u16::from(frame[total - 2]) << 8) | u16::from(frame[total - 1]);
    if crc_calc != crc_recv {
        return Vec::new();
    }

    let ndst = usize::from(frame[16]);
    if 17 + ndst + 2 + 8 + 2 > total {
        return Vec::new();
    }

    let counter = frame[1];
    let src = (u32::from(frame[7]) << 16) | (u32::from(frame[8]) << 8) | u32::from(frame[9]);

    let channel: String = (0..ndst)
        .map(|i| format!("{:02X}", frame[17 + i]))
        .collect();

    let mut enc = [0u8; 8];
    enc.copy_from_slice(&frame[17 + ndst + 2..17 + ndst + 2 + 8]);
    elero_decode_command(&mut enc);

    let command = match enc[2] {
        0x20 => "Up",
        0x10 => "Stop",
        0x40 => "Down",
        _ => "?",
    };

    vec![make("Elero")
        .device(format!("{src:06X}"))
        .extra("channel", channel)
        .extra("command", command)
        .extra("counter", counter.to_string())
        .extra("mic", "CRC")
        .raw(&frame[..total])]
}

// ---------------------------------------------------------------------------
// elsner_solexa.c — Elsner Solexa 230V handset and outdoor sensor
// ---------------------------------------------------------------------------
/// `spread_k(x) = ((x << k) & 0xff) | (x.b0 ? (2^k - 1) : 0)`.
fn elsner_spread(x: u8, k: u32) -> u8 {
    let mut v = x.wrapping_shl(k);
    if x & 1 != 0 {
        v |= ((1u32 << k) - 1) as u8;
    }
    v
}

/// One state-code transition step.
fn elsner_step(prev: u8, base: u8, old: i32, new_: i32) -> u8 {
    (i32::from(elsner_spread(prev, 1)) + i32::from(base) + new_ - old) as u8
}

/// Self-synchronizing transform, G(x) = x^7 + x^5 + 1.
fn elsner_descramble(input: &[u8], out: &mut [u8], nbytes: usize) {
    out[..nbytes].fill(0);
    for n in 0..nbytes * 8 {
        let mut bit = (input[n / 8] >> (7 - n % 8)) & 1;
        if n >= 5 {
            bit ^= (input[(n - 5) / 8] >> (7 - (n - 5) % 8)) & 1;
        }
        if n >= 7 {
            bit ^= (input[(n - 7) / 8] >> (7 - (n - 7) % 8)) & 1;
        }
        out[n / 8] |= bit << (7 - n % 8);
    }
}

/// `q[n] = onair[n] ^ onair[n-7]`, used to locate the family/branch bits.
fn elsner_lag7(input: &[u8], out: &mut [u8], nbytes: usize) {
    out[..nbytes].fill(0);
    for n in 0..nbytes * 8 {
        let mut bit = (input[n / 8] >> (7 - n % 8)) & 1;
        if n >= 7 {
            bit ^= (input[(n - 7) / 8] >> (7 - (n - 7) % 8)) & 1;
        }
        out[n / 8] |= bit << (7 - n % 8);
    }
}

fn elsner_command_name(token: u16) -> Option<&'static str> {
    match token {
        0xcc00 => Some("close"),
        0xbb00 => Some("open"),
        0xbd00 => Some("stop_or_release"),
        0x00ef => Some("automode_a"),
        0x00e3 => Some("automode_b"),
        0xaac0 => Some("filler"),
        0xa9c0 => Some("automode_companion"),
        _ => None,
    }
}

pub fn elsner_solexa(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(anchor) = row.find_pattern(&[0x0a], 8) else {
        return Vec::new();
    };
    let pos = anchor + 8;

    let len = row.bits;
    if pos >= len || len - pos < 38 * 8 {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 38);

    // CRC-16 is over the on-air (scrambled) bytes.
    let crc_calc = crc16(0x1021, 0x68b3, &b[..36]);
    let crc_msg = (u16::from(b[36]) << 8) | u16::from(b[37]);
    if crc_calc != crc_msg {
        return Vec::new();
    }

    let mut p = [0u8; 36];
    elsner_descramble(&b, &mut p, 36);

    let id_str = format!("{:02x}{:02x}{:02x}{:02x}", p[0], p[1], p[2], p[3]);
    let payload_str = hex_join(&p[4..36]);

    // Raw on-air p0..p10 rolling-state model; p3/p4/p5 validate the expansion.
    let rp0 = b[4];
    let param_ok = b[7] == (elsner_spread(rp0, 3).wrapping_add(0x48))
        && b[8] == (elsner_spread(rp0, 4).wrapping_add(0xd0))
        && b[9] == (elsner_spread(rp0, 5).wrapping_add(0xa0));
    let counter = b[5].wrapping_sub(elsner_spread(rp0, 1));

    let mut q = [0u8; 36];
    elsner_lag7(&b, &mut q, 36);
    let family1 = (q[4 + 3] >> 4) & 1;

    let mut command = None;
    if param_ok && family1 != 0 {
        let branch1 = (q[4 + 17] >> 2) & 1;

        let l12 = i32::from(parity8(rp0 & 0xf9));
        let l13 = i32::from(parity8(rp0 & 0xfd));
        let l14 = 1 ^ i32::from(parity8(rp0 & 0xff));
        let l17 = i32::from(parity8(rp0 & 0xfe));
        let l18 = 1 ^ i32::from(parity8(rp0 & 0xff));
        let l19 = i32::from(parity8(rp0 & 0xfe));

        let (exp0, exp1, obs0, obs1);
        if branch1 == 0 {
            exp0 = elsner_step(b[4 + 12], 0x6a, l12, l13);
            exp1 = elsner_step(exp0, 0x30, l13, l14);
            obs0 = b[4 + 13];
            obs1 = b[4 + 14];
        } else {
            exp0 = elsner_step(b[4 + 17], 0x30, l17, l18);
            exp1 = elsner_step(exp0, 0x30, l18, l19);
            obs0 = b[4 + 18];
            obs1 = b[4 + 19];
        }
        let token = (u16::from(obs0.wrapping_sub(exp0)) << 8) | u16::from(obs1.wrapping_sub(exp1));
        command = elsner_command_name(token);
    }

    let mut d = make("Elsner-Solexa").device(id_str);
    if param_ok {
        d = d
            .extra("rolling", format!("{rp0:02x}"))
            .extra("counter", counter.to_string());
    }
    if let Some(command) = command {
        d = d.extra("command", command);
    }
    vec![d.extra("data", payload_str).extra("mic", "CRC").raw(&b)]
}

// ---------------------------------------------------------------------------
// esic_emt7110.c — ESIC EMT7110 power meter
// ---------------------------------------------------------------------------
pub fn esic_emt7110(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xaa, 0x2d, 0xd4];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 120 || row.bits > 140 {
        return Vec::new();
    }

    let Some(start) = row.find_pattern(&PREAMBLE, 24) else {
        return Vec::new();
    };
    let offset = start + 24;
    if offset > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, offset, 12);

    if add_bytes(&b) & 0xff != 0 {
        return Vec::new();
    }

    let id = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);
    let pairing = (b[4] & 0x80) >> 7;
    let connected = (b[4] & 0x40) >> 6;
    let power_raw = (u16::from(b[4] & 0x3f) << 8) | u16::from(b[5]);
    let power_w = f64::from(power_raw) * 0.5;
    let current_ma = (u16::from(b[6]) << 8) | u16::from(b[7]);
    let current_a = f64::from(current_ma) * 0.001;
    let voltage_v = (f64::from(b[8]) + 256.0) * 0.5;
    let energy_raw = (u16::from(b[9] & 0x3f) << 8) | u16::from(b[10]);
    let energy_kwh = f64::from(energy_raw) * 0.01;

    vec![make("ESIC-EMT7110")
        .device(format!("{id:08x}"))
        .reading(IsmQuantity::PowerW, power_w)
        .reading(IsmQuantity::CurrentA, current_a)
        .reading(IsmQuantity::VoltageV, voltage_v)
        .reading(IsmQuantity::EnergyKwh, energy_kwh)
        .extra("pairing", pairing.to_string())
        .extra("connected", connected.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// flowis.c — Flowis flow meters
// ---------------------------------------------------------------------------
pub fn flowis(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xaa, 0xd3, 0x91, 0xd3, 0x91];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(start) = row.find_pattern(&PREAMBLE, 48) else {
        return Vec::new();
    };

    // Missing length byte.
    if start + 7 * 8 > row.bits {
        return Vec::new();
    }

    let len = usize::from(get_byte(row, start + 48));

    // Truncated message.
    if start + 48 + (len + 3) * 8 > row.bits {
        return Vec::new();
    }

    let mut frame = vec![0u8; len + 3];
    frame[0] = len as u8;
    let body = get_bytes(row, start + 56, len + 2);
    frame[1..].copy_from_slice(&body);

    let crc = crc16(0x8005, 0xffff, &frame[..len + 1]);
    if ((u16::from(frame[len + 1]) << 8) | u16::from(frame[len + 2])) != crc {
        return Vec::new();
    }

    let msg_type = frame[1];
    if msg_type != 1 && msg_type != 2 {
        return Vec::new();
    }
    if (msg_type == 1 && len < 15) || (msg_type == 2 && len < 19) {
        return Vec::new();
    }

    let id = (u32::from(frame[5]) << 24)
        | (u32::from(frame[4]) << 16)
        | (u32::from(frame[3]) << 8)
        | u32::from(frame[2]);

    if msg_type == 2 {
        let mut d = make("Flowis")
            .device(id.to_string())
            .extra("msg_type", msg_type.to_string());
        for month in 0..7 {
            let offset = 6 + month * 2;
            let consumption =
                f64::from(u16::from_le_bytes([frame[offset], frame[offset + 1]])) / 1000.0;
            d = d.extra(
                &format!("consumption_month_{month}_m3"),
                format!("{consumption:.3}"),
            );
        }
        return vec![d.extra("mic", "CRC").raw(&frame)];
    }

    let volume = (u32::from(frame[13]) << 16) | (u32::from(frame[12]) << 8) | u32::from(frame[11]);

    let fts_year = i32::from(frame[10] >> 2) + 2000;
    let fts_mth = i32::from((frame[9] >> 6) | ((frame[10] & 3) << 2));
    let fts_day = i32::from((frame[9] & 0x3e) >> 1);
    let fts_hour = i32::from((frame[8] >> 4) | ((frame[9] & 1) << 4));
    let fts_min = i32::from(((frame[8] & 0xf) << 2) | ((frame[7] & 0xc0) >> 6));
    let fts_sec = i32::from(frame[7] & 0x3f);
    let device_time =
        format!("{fts_year:4}-{fts_mth:02}-{fts_day:02}T{fts_hour:02}:{fts_min:02}:{fts_sec:02}");

    vec![make("Flowis")
        .device(id.to_string())
        .extra("msg_type", msg_type.to_string())
        .extra("volume_m3", format!("{:.3}", f64::from(volume) / 1000.0))
        .extra("device_time", device_time)
        .extra("alarm", frame[15].to_string())
        .extra("backflow", frame[14].to_string())
        .extra("mic", "CRC")
        .raw(&frame)]
}

// ---------------------------------------------------------------------------
// forever_young_rth11.c — Forever Young RTH11 temp/humidity sensor
// ---------------------------------------------------------------------------
const RTH11_BITS: usize = 80;
const RTH11_PREAMBLE_BITS: usize = 31;
const RTH11_ROW_MIN: usize = 161;
const RTH11_ROW_MAX: usize = 260;
const RTH11_SYMBOL_ZERO: u32 = 0x4000_0002; // "01"
const RTH11_SYMBOL_ONE: u32 = 0x2000_0003; // "001"

/// `symbol_match` from bit_util.c: `symbol` carries its length in the low bits
/// and the pattern in the top bits.
fn symbol_match(row: &BitRow, offset: usize, num_bits: usize, symbol: u32) -> Option<usize> {
    let symbol_len = (symbol & 0x1f) as usize;
    if symbol_len == 0 || num_bits < symbol_len {
        return None;
    }
    for pos in 0..symbol_len {
        let m_bit = row.get_bit(offset + pos);
        let s_bit = ((symbol >> (31 - pos)) & 1) as u8;
        if m_bit != s_bit {
            return None;
        }
    }
    Some(symbol_len)
}

/// `extract_bits_symbols` from bit_util.c (sync symbol unused here).
fn extract_bits_symbols(
    row: &BitRow,
    offset: usize,
    num_bits: usize,
    zero: u32,
    one: u32,
    dst: &mut [u8],
) -> usize {
    let mut offset = offset;
    let mut left = num_bits;
    let mut dst_len = 0usize;

    while left >= 1 {
        if let Some(n) = symbol_match(row, offset, left, zero) {
            offset += n;
            left -= n;
            dst_len += 1;
        } else if let Some(n) = symbol_match(row, offset, left, one) {
            offset += n;
            left -= n;
            dst[dst_len / 8] |= 0x80 >> (dst_len % 8);
            dst_len += 1;
        } else {
            break;
        }
    }
    dst_len
}

pub fn forever_young_rth11(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xa5, 0x29, 0x4a, 0x52];

    // The sync gap splits the repeats into rows.
    let Some(row_index) = bb.find_repeated_row(2, RTH11_ROW_MIN) else {
        return Vec::new();
    };
    let row = &bb.rows[row_index];
    let len = row.bits;
    if len > RTH11_ROW_MAX {
        return Vec::new();
    }

    let Some(pos) = row.find_pattern(&PREAMBLE, RTH11_PREAMBLE_BITS) else {
        return Vec::new();
    };
    if pos + RTH11_PREAMBLE_BITS + 68 > len {
        return Vec::new();
    }

    let mut b = [0u8; RTH11_ROW_MAX / 16 + 1];
    let n = extract_bits_symbols(
        row,
        pos + 1,
        len - pos - 1,
        RTH11_SYMBOL_ZERO,
        RTH11_SYMBOL_ONE,
        &mut b,
    );
    // The very last gap is sometimes not seen, so one missing bit is accepted
    // and the CRC decides.
    if n < RTH11_BITS - 1 {
        return Vec::new();
    }
    reflect_bytes(&mut b[..RTH11_BITS / 8]);

    if b[0] != 0xaa {
        return Vec::new();
    }

    let crc = crc8(0x59, 0x00, &b[2..9]) ^ 0xe4;
    if crc != b[9] && b[9] & 0x80 == 0 && crc == (b[9] | 0x80) {
        b[9] |= 0x80;
    }
    if crc != b[9] {
        return Vec::new();
    }

    let id = (u16::from(b[3]) << 8) | u16::from(b[4]);
    let mut temp_raw = i32::from((u16::from(b[6] & 0x0f) << 8) | u16::from(b[5]));
    let flags = b[6] >> 4;
    let humidity = b[7] & 0x7f;
    let button = b[7] >> 7;
    let counter = b[8];
    if temp_raw > 2047 {
        temp_raw -= 4096;
    }
    let temp_c = f64::from(temp_raw) * 0.1;

    // Sanity: specified -20 to 60 C, 0 to 99 %.
    if temp_c < -40.0 || temp_c > 80.0 || humidity > 100 {
        return Vec::new();
    }

    // The flags are not visible for negative temperatures.
    let battery_known = temp_raw >= 0;
    let battery_low = flags & 0x8;

    let mut d = make("ForeverYoung-RTH11")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("humidity", humidity.to_string())
        .extra("counter", counter.to_string())
        .extra("flags", format!("{flags:x}"));
    if battery_known {
        d = d.extra("battery_ok", bool_int(battery_low == 0));
    }
    if button != 0 {
        d = d.extra("button", button.to_string());
    }
    vec![d.extra("mic", "CRC").raw(&b[..RTH11_BITS / 8])]
}

// ---------------------------------------------------------------------------
// Registry entries
// ---------------------------------------------------------------------------
pub fn entries() -> Vec<Protocol> {
    vec![
        // ant_antplus.c: FSK_PULSE_PCM (sync width 8 is not used by the slicer)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(1.0, 500.0, 500.0)
            },
            ant_antplus,
        ),
        // baylan_um1.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(26.0, 0.0, 1000.0)
            },
            baylan_um1,
        ),
        // bresser_garden.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(50.0, 0.0, 10000.0)
            },
            bresser_garden,
        ),
        // bresser_lightning.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(124.0, 0.0, 25000.0)
            },
            bresser_lightning,
        ),
        // ctt_life_power_hybrid.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(40.0, 0.0, 500.0)
            },
            ctt_life_power_hybrid,
        ),
        // deltadore_x3d.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(25.0, 0.0, 800.0)
            },
            deltadore_x3d,
        ),
        // elero.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(13.0, 0.0, 4000.0)
            },
            elero,
        ),
        // elsner_solexa.c: FSK_PULSE_MANCHESTER_ZEROBIT
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::manchester(11.0, 25.0)
            },
            elsner_solexa,
        ),
        // esic_emt7110.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(104.0, 0.0, 10000.0)
            },
            esic_emt7110,
        ),
        // flowis.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(10.0, 0.0, 5000.0)
            },
            flowis,
        ),
        // forever_young_rth11.c: FSK_PULSE_PCM
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(416.0, 2000.0, 4000.0)
            },
            forever_young_rth11,
        ),
    ]
}
