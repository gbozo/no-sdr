//! Batch 14 of the native rtl_433 device port.
//!
//! These are the `alps_fwb1u545` … `oil_smart` FSK decoders from the upstream
//! device list. Each function follows the corresponding `src/devices/*.c`
//! callback closely; the section comments name the upstream file. The
//! checksum variants the callbacks use (`crc8le`, `crc16lsb`) and the UART
//! byte framing used by Somfy io-homecontrol are kept local to this batch.

use crate::decoders::ism::bitbuffer::{manchester_decode, BitBuffer, BitRow, OokSpec};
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

/// rtl_433's `crc8le`: reflected CRC-8 (LSB-first, reflected input and output).
fn crc8le(data: &[u8], poly: u8, init: u8) -> u8 {
    let mut remainder = reverse8(init);
    let polynomial = reverse8(poly);
    for &byte in data {
        remainder ^= byte;
        for _ in 0..8 {
            remainder = if remainder & 1 != 0 {
                (remainder >> 1) ^ polynomial
            } else {
                remainder >> 1
            };
        }
    }
    remainder
}

/// rtl_433's `crc16lsb`: reflected CRC-16 (LSB-first, no output reflection).
fn crc16lsb(data: &[u8], poly: u16, init: u16) -> u16 {
    let mut remainder = init;
    for &byte in data {
        remainder ^= u16::from(byte);
        for _ in 0..8 {
            remainder = if remainder & 1 != 0 {
                (remainder >> 1) ^ poly
            } else {
                remainder >> 1
            };
        }
    }
    remainder
}

/// `bitbuffer_search` from an arbitrary offset.
fn find_pattern_from(row: &BitRow, pattern: &[u8], bits: usize, from: usize) -> Option<usize> {
    if bits == 0 || row.bits < bits || from > row.bits - bits {
        return None;
    }
    (from..=row.bits - bits).find(|&at| row.pattern_at(pattern, bits, at))
}

/// `bitrow_snprint` with the whole slice.
fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `bitrow_snprint(&bytes[start], count * 8, ...)`, clamped to the slice.
fn hex_slice(bytes: &[u8], start: usize, count: usize) -> String {
    let end = start.saturating_add(count).min(bytes.len());
    if start >= end {
        String::new()
    } else {
        hex_bytes(&bytes[start..end])
    }
}

/// `extract_bytes_uart_8n1`: pull 8N1 framed bytes out of a bit row.
fn uart_8n1(row: &BitRow, mut offset_bits: usize, mut num_bits: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while num_bits >= 10 {
        let startb = row.get_bit(offset_bits);
        offset_bits += 1;
        let mut datab = 0u8;
        for _ in 0..8 {
            datab = (datab << 1) | row.get_bit(offset_bits);
            offset_bits += 1;
        }
        let stopb = row.get_bit(offset_bits);
        offset_bits += 1;
        if startb & 1 != 0 {
            break; // start-bit error
        }
        if stopb & 1 != 1 {
            break; // stop-bit error
        }
        out.push(reverse8(datab));
        num_bits -= 10;
    }
    out
}

// ---------------------------------------------------------------------------
// alps_fwb1u545.c — Alps FWB1U545 car remote
// ---------------------------------------------------------------------------
pub fn alps_fwb1u545(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits != 76 {
        return Vec::new();
    }
    let b = row_bytes(row, 9);

    // Check preamble and button XOR.
    if b[0] != 0x55 || b[5] != b[6] {
        return Vec::new();
    }

    let id = (u32::from(b[1]) << 24)
        | (u32::from(b[2]) << 16)
        | (u32::from(b[3]) << 8)
        | u32::from(b[4]);
    if id == 0 || id == 0xffff_ffff {
        return Vec::new();
    }

    let button = b[5] >> 4;
    let button_str = match button {
        0xe => "Lock",
        0xc => "Panic",
        0x5 => "Panic Held",
        0x1 => "Unlock",
        _ => "?",
    };
    let sequence = (u16::from(b[7]) << 8) | u16::from(b[8]);

    vec![make("Alps-FWB1U545")
        .device(format!("{id:08X}"))
        .extra("button_code", button.to_string())
        .extra("button_str", button_str)
        .extra("sequence", sequence.to_string())
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// arexx_ml.c — Arexx Multilogger IP-HA90, IP-TH78EXT, TSN-70E
// ---------------------------------------------------------------------------
pub fn arexx_ml(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let mut row = bb.rows[0].clone();
    if row.bits < 64 || row.bits > 140 {
        return Vec::new();
    }
    row.invert();

    let Some(pos) = row.find_pattern(&[0xaa, 0xaa, 0x55], 24) else {
        return Vec::new();
    };
    let pos = pos + 24;
    if pos + 64 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(&row, pos, 9);
    let msg_len = usize::from(b[0]);
    if msg_len == 0 || msg_len > 7 {
        return Vec::new();
    }
    if crc8le(&b[..msg_len], 0x31, 0x00) != b[msg_len] {
        return Vec::new();
    }

    let mut id = (i32::from(b[2]) << 8) | i32::from(b[1]); // little-endian
    let mut sens_val = (i32::from(b[3]) << 8) | i32::from(b[4]); // big-endian?

    let mut temp_c = 0.0f64;
    let mut humidity = 0.0f64;
    let mut is_humi = false;
    let mut is_temp = false;
    let mut is_alert = false;
    let mut temp_alert = 0i32;

    if msg_len == 5 && (id & 0xF000) == 0x2000 {
        // Temperature reading from TL-3TSN, TSN-33MN, etc.
        is_temp = true;
        temp_c = f64::from(sens_val as i16) * 0.0078125;
    } else if msg_len == 5 && (id & 0xF001) == 0x4000 {
        // Temperature reading from TSN-TH70E, IP-TH70EXT, etc. (SHT10)
        is_temp = true;
        temp_c = f64::from(sens_val) * 0.01 - 40.0;
    } else if msg_len == 5 && (id & 0xF001) == 0x4001 {
        // Humidity reading from TSN-TH70E, IP-TH70EXT, etc. (SHT10)
        is_humi = true;
        sens_val = i32::from(sens_val as i16);
        let s = f64::from(sens_val);
        humidity = -2.0468 + 0.0367 * s - 1.5955e-6 * s * s;
    } else if msg_len == 6 {
        // MCP9808 ambient temperature register "5-4".
        is_temp = true;
        is_alert = true;
        temp_alert = (sens_val >> 13) & 7;
        let temp_raw = sign_extend(((sens_val as u64) << 3) & 0xffff, 16);
        temp_c = (temp_raw / 128) as f64;
    } else if msg_len == 7 {
        // TSN-70E variant with an extended, 24-bit ID.
        id = (i32::from(b[3]) << 16) | (i32::from(b[2]) << 8) | i32::from(b[1]);
        sens_val = (i32::from(b[5]) << 8) | i32::from(b[6]);
        if id & 1 != 0 {
            is_humi = true;
            sens_val = i32::from(sens_val as i16);
            let s = f64::from(sens_val);
            humidity = -2.0468 + 0.0367 * s - 1.5955e-6 * s * s;
        } else {
            is_temp = true;
            temp_c = f64::from(sens_val) * 0.01 - 40.0;
        }
    }

    let mut d = make("Arexx-ML").device(format!("{id:06x}"));
    if is_temp {
        d = d.reading(IsmQuantity::TempC, temp_c);
    }
    if is_alert {
        d = d.extra("temperature_alert", format!("{temp_alert:x}"));
    }
    if is_humi {
        d = d.reading(IsmQuantity::HumidityPct, humidity);
    }
    vec![d
        .extra("sensor_raw", format!("{sens_val:04x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// opel_mokka.c — Opel Mokka car key
// ---------------------------------------------------------------------------
pub fn opel_mokka(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for row in &bb.rows {
        if row.bits != 268 {
            continue;
        }
        let b = row_bytes(row, 34);

        // Zero-filled preamble.
        if b[..11].iter().any(|v| *v != 0) {
            continue;
        }

        let temp_id = row.extract(90, 11);
        let key_id = (u16::from(temp_id[0]) << 3) | (u16::from(temp_id[1]) >> 5);

        // Payload is sent twice, so verify that the ids match.
        let check = row.extract(90 + 12 * 8 + 1, 11);
        let check_id = (u16::from(check[0]) << 3) | (u16::from(check[1]) >> 5);
        if key_id != check_id {
            continue;
        }
        if key_id == 0 {
            continue;
        }

        let event_type = ((b[12] & 0x07) << 2) | ((b[13] & 0xc0) >> 6);
        let code = row.extract(90 + 17, 64);

        out.push(
            make("Opel-Mokka")
                .device(key_id.to_string())
                .extra("event", event_type.to_string())
                .extra("code", hex_bytes(&code))
                .raw(&b),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// somfy_iohc.c — Somfy io-homecontrol
// ---------------------------------------------------------------------------
pub fn somfy_iohc(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(start) = row.find_pattern(&[0x57, 0xfd, 0x99], 24) else {
        return Vec::new();
    };
    let offset = start + 24;
    if offset >= row.bits {
        return Vec::new();
    }
    let num_bits = (row.bits - offset).min(34 * 10);

    let b = uart_8n1(row, offset, num_bits);
    if b.len() < 11 {
        return Vec::new();
    }

    let msg_len = usize::from(b[0] & 0x1f);
    if b.len() < msg_len + 3 {
        return Vec::new();
    }
    if msg_len < 8 {
        return Vec::new();
    }
    let len = msg_len + 3;

    let msg_end_flag = (b[0] & 0x80) >> 7;
    let msg_start_flag = (b[0] & 0x40) >> 6;
    let msg_protocol_mode = (b[0] & 0x20) >> 5;

    let msg_use_beacon = (b[1] & 0x80) >> 7;
    let msg_is_routed = (b[1] & 0x40) >> 6;
    let msg_low_power_mode = (b[1] & 0x20) >> 5;
    let msg_protocol_version = b[1] & 0x03;

    let msg_dst_addr = (u32::from(b[2]) << 16) | (u32::from(b[3]) << 8) | u32::from(b[4]);
    let msg_src_addr = (u32::from(b[5]) << 16) | (u32::from(b[6]) << 8) | u32::from(b[7]);
    let msg_cmd_id = b[8];

    let mut msg_seq_nr = 0u16;
    let mut msg_mac = String::new();

    let mut data_length = msg_len - 8;
    let msg_data;
    if msg_protocol_mode == 0 || data_length < 8 {
        msg_data = hex_slice(&b, 9, data_length);
    } else {
        data_length -= 8;
        msg_data = hex_slice(&b, 9, data_length);
        msg_seq_nr = (u16::from(b[9 + data_length]) << 8) | u16::from(b[9 + data_length + 1]);
        msg_mac = hex_slice(&b, 9 + data_length + 2, 6);
    }

    if crc16lsb(&b[..len], 0x8408, 0x0000) != 0 {
        return Vec::new();
    }

    let mut d = make("Somfy-IOHC")
        .device(format!("{msg_src_addr:06x}"))
        .extra("dst_id", format!("{msg_dst_addr:06x}"))
        .extra("msg_type", format!("{msg_cmd_id:02x}"))
        .extra("msg", msg_data)
        .extra(
            "mode",
            if msg_protocol_mode != 0 {
                "One-way"
            } else {
                "Two-way"
            },
        )
        .extra("version", msg_protocol_version.to_string());
    if msg_protocol_mode == 1 {
        d = d
            .extra("counter", msg_seq_nr.to_string())
            .extra("mac", msg_mac);
    }
    vec![d
        .extra("flag_end", msg_end_flag.to_string())
        .extra("flag_start", msg_start_flag.to_string())
        .extra("flag_mode", msg_protocol_mode.to_string())
        .extra("flag_beacon", msg_use_beacon.to_string())
        .extra("flag_routed", msg_is_routed.to_string())
        .extra("flag_lpm", msg_low_power_mode.to_string())
        .extra("mic", "CRC")
        .raw(&b[..len])]
}

// ---------------------------------------------------------------------------
// steelmate.c — Steelmate TPMS
// ---------------------------------------------------------------------------
pub fn steelmate(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        let row_len = row.bits;
        if !matches!(row_len, 72 | 73 | 208 | 209) {
            continue;
        }

        let Some(bitpos) = row.find_pattern(&[0x00, 0x00, 0x7f], 24) else {
            continue;
        };
        if bitpos > row_len - 72 {
            continue;
        }

        // Payload is inverted Manchester encoded with swapped MSB/LSB.
        let mut inv = row.clone();
        inv.invert();
        let mut b = get_bytes(&inv, bitpos, 9);
        reflect_bytes(&mut b);

        // Checksum is a sum of all the other values.
        if (add_bytes(&b[2..8]) as u8) != b[8] {
            continue;
        }

        let id1 = b[3];
        let id2 = b[4];
        let p1 = b[5];
        let temp_c = i32::from(b[6]) - 50;
        let b1 = b[7];
        let battery_mv = 3900 - i32::from(b1) * 10;

        let sensor_id = (u16::from(id1) << 8) | u16::from(id2);
        let pressure_kpa = f64::from(p1) * 3.125; // Bar at scale 32 -> kPa

        let mut d = make("Steelmate")
            .extra("type", "TPMS")
            .device(format!("0x{sensor_id:04x}"))
            .reading(IsmQuantity::PressureKpa, pressure_kpa)
            .reading(IsmQuantity::TempC, f64::from(temp_c));
        if b1 < 0xFE {
            d = d.extra("battery_mV", battery_mv.to_string());
        }
        if b1 == 0xFF {
            d = d.extra("alarm", "fast leak");
        }
        if b1 == 0xFE {
            d = d.extra("alarm", "slow leak");
        }
        return vec![d.extra("mic", "CHECKSUM").raw(&b)];
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// tfa_marbella.c — TFA Dostmann Marbella (30.3238.06)
// ---------------------------------------------------------------------------
pub fn tfa_marbella(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    // Upstream compares bitpos (0) against the row length.
    if row.bits == 0 {
        return Vec::new();
    }

    let Some(start_pos) = row.find_pattern(&[0xaa, 0x2d, 0xd4], 24) else {
        return Vec::new();
    };
    let msg = get_bytes(row, start_pos, 11);

    if msg[9] != 0xAA {
        return Vec::new();
    }

    // Rev-Galois with gen 0x31 and key 0x31 over the 7 bytes after the sync.
    if lfsr_digest8_reflect(&msg[3..10], 0x31, 0x31) != msg[10] {
        return Vec::new();
    }

    let temp_raw = (u16::from(msg[7]) << 4) | u16::from(msg[8] >> 4);
    let temp_c = (f64::from(temp_raw) - 400.0) * 0.1;
    let battery_low = (msg[6] >> 7) & 0x01;
    let counter = (msg[6] >> 1) & 0x07;
    let serialnr = (u32::from(msg[3]) << 16) | (u32::from(msg[4]) << 8) | u32::from(msg[5]);

    vec![make("TFA-Marbella")
        .device(format!("{serialnr:06x}"))
        .extra("counter", counter.to_string())
        .extra("battery_ok", bool_int(battery_low == 0))
        .reading(IsmQuantity::TempC, temp_c)
        .extra("mic", "CRC")
        .raw(&msg)]
}

// ---------------------------------------------------------------------------
// tfa_14_1504_v2.c — TFA Dostmann 14.1504.V2 grill thermometer
// ---------------------------------------------------------------------------
pub fn tfa_14_1504_v2(bb: &BitBuffer) -> Vec<Decoded> {
    const NUM_BITS_PREAMBLE: usize = 24;
    const NUM_BYTES_DATA: usize = 5;
    const NUM_BITS_TOTAL: usize = NUM_BITS_PREAMBLE + NUM_BYTES_DATA * 8;
    const NUM_BITS_MAX: usize = NUM_BITS_TOTAL + 12;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let available_bits = row.bits;
    if available_bits < NUM_BITS_TOTAL {
        return Vec::new();
    }

    let Some(start_pos) = row.find_pattern(&[0xaa, 0xaa, 0x5c], NUM_BITS_PREAMBLE) else {
        return Vec::new();
    };
    let available_bits = available_bits - start_pos;
    if available_bits < NUM_BITS_PREAMBLE {
        return Vec::new();
    }
    if available_bits < NUM_BITS_TOTAL || available_bits > NUM_BITS_MAX {
        return Vec::new();
    }

    let b = get_bytes(row, start_pos + NUM_BITS_PREAMBLE, NUM_BYTES_DATA);

    let flags = b[0] >> 4;
    // Ignore the resync button.
    if (flags & 0x5) == 0x5 {
        return Vec::new();
    }
    let battery_ok = (flags & 0x2) != 0;

    if b[2] != 0xff {
        return Vec::new();
    }

    let calc_mic = lfsr_digest16(&b[..3], 0x8810, 0x0d42) ^ 0x16eb;
    let data_mic = (u16::from(b[3]) << 8) + u16::from(b[4]);
    if calc_mic != data_mic {
        return Vec::new();
    }

    // The last 2 bits are always zero.
    let raw_temp = (u16::from(b[0] & 0xf) << 6) + u16::from(b[1] >> 2);
    let is_probe_connected = raw_temp != 0x1c0;
    let temp_c = f64::from(i32::from(raw_temp) - 532);

    let mut d = make("TFA-141504v2")
        .extra("battery_ok", bool_int(battery_ok))
        .extra("probe_fail", bool_int(!is_probe_connected));
    if is_probe_connected {
        d = d.reading(IsmQuantity::TempC, temp_c);
    }
    vec![d.extra("mic", "CRC").raw(&b)]
}

// ---------------------------------------------------------------------------
// rojaflex.c — RojaFlex shutter and remote devices
// ---------------------------------------------------------------------------
pub fn rojaflex(bb: &BitBuffer) -> Vec<Decoded> {
    const DATAFRAME_BITCOUNT_INCL_CRC: usize = 88;
    const MESSAGE_CRC_BITCOUNT: usize = 16;

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let Some(start_pos) = row.find_pattern(&[0xaa, 0xaa, 0xd3, 0x91, 0xd3, 0x91], 48) else {
        return Vec::new();
    };
    if start_pos >= row.bits {
        return Vec::new();
    }
    let dataframe_bitcount = (row.bits - start_pos - 48) & !1usize;
    if dataframe_bitcount < DATAFRAME_BITCOUNT_INCL_CRC - MESSAGE_CRC_BITCOUNT
        || dataframe_bitcount > DATAFRAME_BITCOUNT_INCL_CRC
    {
        return Vec::new();
    }

    let msg = row.extract(start_pos + 48, dataframe_bitcount);
    let has_crc = dataframe_bitcount == DATAFRAME_BITCOUNT_INCL_CRC;

    if has_crc {
        let crc_message = (u16::from(msg[9]) << 8) | u16::from(msg[10]);
        let crc_calc = crc16(0x8005, 0xffff, &msg[..9]); // CRC-16/CMS
        if crc_message != crc_calc {
            return Vec::new();
        }
    }

    const DEVICE_TYPE_UNKNOWN: u8 = 0x0;
    const DEVICE_TYPE_SHUTTER: u8 = 0x5;
    const DEVICE_TYPE_REMOTE: u8 = 0xa;
    const DEVICE_TYPE_BRIDGE: u8 = 0xb;

    let id = (u32::from(msg[1]) << 20)
        | (u32::from(msg[2]) << 12)
        | (u32::from(msg[3]) << 4)
        | u32::from(msg[4] >> 4);
    let token = (u16::from(msg[7]) << 8) | u16::from(msg[8]);

    let mut device_type = DEVICE_TYPE_UNKNOWN;
    if (msg[5] & 0xF) == 0x5 {
        device_type = DEVICE_TYPE_SHUTTER;
    } else if (msg[5] & 0xF) == 0xa {
        // The bridge clones a remote signal but does not send a CRC.
        device_type = if has_crc {
            DEVICE_TYPE_REMOTE
        } else {
            DEVICE_TYPE_BRIDGE
        };
    }

    let cmd_str = match msg[5] {
        0x0a => "Stop",
        0x1a => "Up",
        0x8a => "Down",
        0x9a => "Save/Unsave position",
        0xda => "Go saved position",
        0xea => "Request Status",
        0x85 => "Pos. Status 0%",
        0x95 => "Pos. Status 20%",
        0xA5 => "Pos. Status 40%",
        0xB5 => "Pos. Status 60%",
        0xC5 => "Pos. Status 80%",
        0xD5 => "Pos. Status 100%",
        _ => "unknown",
    };

    let model = match device_type {
        DEVICE_TYPE_SHUTTER => "RojaFlex-Shutter",
        DEVICE_TYPE_REMOTE => "RojaFlex-Remote",
        DEVICE_TYPE_BRIDGE => "RojaFlex-Bridge",
        _ => "RojaFlex-Other",
    };

    let mut d = make(model)
        .device(format!("{id:07x}"))
        .extra("channel", (msg[4] & 0xF).to_string())
        .extra("token", format!("{token:04x}"))
        .extra("cmd_id", format!("{:02x}", msg[5]))
        .extra("cmd_name", cmd_str)
        .extra("cmd_value", msg[6].to_string());
    if has_crc {
        d = d.extra("mic", "CRC");
    }
    vec![d.raw(&msg)]
}

// ---------------------------------------------------------------------------
// oil_watchman.c — Watchman Sonic / Apollo Ultrasonic / Beckett Rocket
// ---------------------------------------------------------------------------
pub fn oil_watchman(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut bitpos = 0usize;

    loop {
        let Some(found) = find_pattern_from(row, &[0xe0], 6, bitpos) else {
            break;
        };
        if found + 136 > row.bits {
            break;
        }

        let start = found + 6;
        let decoded = manchester_decode(row, start, 64);
        let consumed = start + decoded.bits * 2;

        if decoded.bits == 64 {
            let b = row_bytes(&decoded, 8);

            // End of frame is 00xxxxxx or 11xxxxxx depending on the last data bit.
            let postamble: u8 = if b[7] & 1 != 0 { 0xc0 } else { 0x00 };
            let postamble_ok =
                consumed + 2 <= row.bits && row.pattern_at(&[postamble], 2, consumed);

            if postamble_ok && crc8le(&b[..7], 0x31, 0) == b[7] {
                let unit_id = (u32::from(b[0]) << 24)
                    | (u32::from(b[1]) << 16)
                    | (u32::from(b[2]) << 8)
                    | u32::from(b[3]);
                let flags = b[4];
                let maybetemp = b[5] >> 2;
                let temperature = (145.0 - 5.0 * f64::from(maybetemp)) / 3.0;

                let mut depth = 0u16;
                let mut binding_countdown = 0u16;
                if flags & 1 != 0 {
                    binding_countdown = u16::from(b[6]);
                } else {
                    depth = (u16::from(b[5] & 3) << 8) | u16::from(b[6]);
                }

                out.push(
                    make("Oil-SonicSmart")
                        .device(format!("{unit_id:06x}"))
                        .extra("flags", format!("{flags:02x}"))
                        .extra("maybetemp", maybetemp.to_string())
                        .reading(IsmQuantity::TempC, temperature)
                        .extra("binding_countdown", binding_countdown.to_string())
                        .extra("depth_cm", depth.to_string())
                        .raw(&b),
                );
            }
        }

        bitpos = consumed;
    }
    out
}

// ---------------------------------------------------------------------------
// oil_watchman_advanced.c — Watchman Sonic Advanced / Plus, Tekelek
// ---------------------------------------------------------------------------
pub fn oil_watchman_advanced(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE_SYNC_LENGTH_BITS: usize = 40;
    const HEADER_LENGTH_BITS: usize = 8;
    const BODY_LENGTH_BITS: usize = 128;

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut bitpos = 0usize;

    loop {
        let Some(found) = find_pattern_from(
            row,
            &[0xaa, 0xaa, 0xaa, 0x2d, 0xd4, 0x0e],
            PREAMBLE_SYNC_LENGTH_BITS + HEADER_LENGTH_BITS,
            bitpos,
        ) else {
            break;
        };
        if found + BODY_LENGTH_BITS + 1 > row.bits {
            break;
        }

        let start = found + PREAMBLE_SYNC_LENGTH_BITS;
        // +1 extra bit to shift the CRC in case of the issue #3525 frame.
        let msg = get_bytes(row, start, 18);
        bitpos = start + BODY_LENGTH_BITS + HEADER_LENGTH_BITS;

        let crc_msg = (u16::from(msg[15]) << 8) | u16::from(msg[16]);
        let crc_calc = crc16(0x8005, 0, &msg[..15]);
        if crc_calc != crc_msg {
            let crc_msg2 =
                (u16::from(msg[15]) << 9) | (u16::from(msg[16]) << 1) | (u16::from(msg[17]) >> 7);
            if crc_calc != crc_msg2 {
                return out;
            }
        }

        let mcode = (u16::from(msg[1]) << 8) | u16::from(msg[2]);
        if mcode != 0x0401 && mcode != 0x0106 && mcode != 0x0101 {
            return out;
        }

        let serial = (u32::from(msg[3]) << 16) | (u32::from(msg[4]) << 8) | u32::from(msg[5]);
        let status = msg[6];
        let temperature = f64::from((i32::from(msg[7]) - 0x48) / 2);
        let depth = (u16::from(msg[9] & 0x0f) << 8) | u16::from(msg[10]);
        let version = format!(
            "{}.{}.{}.{}",
            msg[11] & 0x0f,
            msg[12] & 0x0f,
            msg[13] & 0x0f,
            msg[14] & 0x0f
        );

        out.push(
            make("Oil-SonicAdv")
                .device(format!("{serial:08}"))
                .extra("version", version)
                .reading(IsmQuantity::TempC, temperature)
                .extra("depth_cm", depth.to_string())
                .extra("status", format!("{status:02x}"))
                .extra("mic", "CRC")
                .raw(&msg),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// oil_standard.c — Oil Ultrasonic STANDARD (FSK and ASK share the callback)
// ---------------------------------------------------------------------------
fn oil_standard_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    // The Smart protocol's 555558 preamble contains a Standard sync at bit 10.
    // Reject clipped Smart packets before the checksumless Standard decoder
    // can accept them.
    if bitpos >= 24 {
        let from = bitpos - 24;
        if find_pattern_from(row, &[0x55, 0x55, 0x58], 24, from) == Some(from) {
            return None;
        }
    }

    let databits = manchester_decode(row, bitpos, 41);
    if databits.bits < 32 || databits.bits > 40 {
        return None;
    }
    if (get_byte(&databits, 32) & 0xfe) != 0 {
        return None;
    }

    let b = row_bytes(&databits, 5);
    let unit_id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let flags = b[2] & !0x0A;
    let alarm = (b[2] & 0x08) >> 3;

    let mut depth = 0u16;
    let mut binding_countdown = 0u16;
    if flags & 1 != 0 {
        binding_countdown = u16::from(b[3]);
    } else {
        depth = (u16::from(b[2] & 0x02) << 7) | u16::from(b[3]);
        if depth > 305 {
            return None;
        }
    }

    Some(
        make("Oil-SonicStd")
            .device(format!("{unit_id:04x}"))
            .extra("flags", format!("{flags:02x}"))
            .extra("alarm", alarm.to_string())
            .extra("binding_countdown", binding_countdown.to_string())
            .extra("depth_cm", depth.to_string())
            .raw(&b),
    )
}

pub fn oil_standard(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();

    for pattern in [&[0x55u8, 0x5D][..], &[0x55, 0x62][..]] {
        let mut bitpos = 0usize;
        while let Some(found) = find_pattern_from(row, pattern, 16, bitpos) {
            if found + 78 > row.bits {
                break;
            }
            if let Some(d) = oil_standard_decode(row, found + 14) {
                out.push(d);
            }
            bitpos = found + 2;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// oil_smart.c — Oil Ultrasonic SMART
// ---------------------------------------------------------------------------
fn oil_smart_decode(row: &BitRow, bitpos: usize) -> Option<Decoded> {
    let databits = manchester_decode(row, bitpos, 64);
    if databits.bits < 64 {
        return None;
    }

    let b = row_bytes(&databits, 8);
    if crc8le(&b[..8], 0x31, 0x00) != 0 {
        return None;
    }

    let unit_id = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);
    let txstatus = if b[4] & 0x40 != 0 { "Rapid" } else { "Normal" };
    // Warm enough to work when the two temperature bits differ.
    let temp_ok = if (b[4] & 0x10) == (b[4] & 0x20) { 0 } else { 1 };
    let battery = (b[4] & 0x04) >> 2;
    let sensor = b[4] & 0x03;
    let counter = (b[5] & 0xf0) >> 4;
    let unknown = (b[5] & 0x0d) >> 1;
    let depth = (u16::from(b[5] & 0x01) << 8) + u16::from(b[6]);

    Some(
        make("Oil-Ultrasonic")
            .device(format!("{unit_id:08x}"))
            .extra("depth_cm", depth.to_string())
            .extra("txstatus", txstatus)
            .extra("temp_ok", temp_ok.to_string())
            .extra("battery_ok", battery.to_string())
            .extra("sensor", sensor.to_string())
            .extra("counter", counter.to_string())
            .extra("unknown", unknown.to_string())
            .extra("mic", "CRC")
            .raw(&b),
    )
}

pub fn oil_smart(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();

    let mut bitpos = 0usize;
    while let Some(found) = find_pattern_from(row, &[0x55, 0x58], 16, bitpos) {
        if found + 128 > row.bits {
            break;
        }
        if let Some(d) = oil_smart_decode(row, found + 16) {
            out.push(d);
        }
        bitpos = found + 2;
    }
    out
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // alps_fwb1u545.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::manchester(500.0, 1500.0)
            },
            alps_fwb1u545,
        ),
        // arexx_ml.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 52.0,
                ..OokSpec::manchester(208.0, 450.0)
            },
            arexx_ml,
        ),
        // opel_mokka.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 25.0,
                ..OokSpec::manchester(100.0, 1000.0)
            },
            opel_mokka,
        ),
        // somfy_iohc.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 6.5,
                ..OokSpec::pcm(26.0, 0.0, 300.0)
            },
            somfy_iohc,
        ),
        // steelmate.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 12.5,
                ..OokSpec::manchester(50.0, 120.0)
            },
            steelmate,
        ),
        // tfa_marbella.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 26.25,
                ..OokSpec::pcm(105.0, 0.0, 2000.0)
            },
            tfa_marbella,
        ),
        // tfa_14_1504_v2.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 90.0,
                ..OokSpec::pcm(360.0, 0.0, 4096.0)
            },
            tfa_14_1504_v2,
        ),
        // rojaflex.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 25.0,
                ..OokSpec::pcm(100.0, 0.0, 102400.0)
            },
            rojaflex,
        ),
        // oil_watchman.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::pcm(1000.0, 0.0, 4000.0)
            },
            oil_watchman,
        ),
        // oil_watchman_advanced.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pcm(500.0, 0.0, 12500.0)
            },
            oil_watchman_advanced,
        ),
        // oil_standard.c (FSK)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pcm(500.0, 0.0, 2000.0)
            },
            oil_standard,
        ),
        // oil_standard.c (ASK)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pcm(500.0, 0.0, 2000.0)
            },
            oil_standard,
        ),
        // oil_smart.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::pcm(500.0, 2000.0, 9000.0)
            },
            oil_smart,
        ),
    ]
}
