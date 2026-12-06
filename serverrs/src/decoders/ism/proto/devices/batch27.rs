//! Batch 27 of the native rtl_433 device port.
//!
//! These are the `malibu_surfband` … `watts_vision` `FSK_PULSE_PCM` decoders
//! from the upstream device list. Each function follows the corresponding
//! `src/devices/*.c` callback closely; the section comments name the upstream
//! file. Every device in this batch is plain PCM, so the registry entries are
//! all `Protocol::fsk_pulse` with the upstream bit width, gap and reset limits.
//!
//! No device in this batch needs an unsupported modulation, so nothing is
//! skipped.

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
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

/// `%02x`-concatenated bytes, the way `bitrow_snprint` reports a bit row.
fn hex_join(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// rtl_433's `lfsr_digest8_reverse`: like [`lfsr_digest8`] but the message
/// bytes are processed last-to-first (the key still rolls right).
fn lfsr_digest8_reverse(message: &[u8], gen: u8, key: u8) -> u8 {
    let mut sum = 0u8;
    let mut key = key;
    for &data in message.iter().rev() {
        for i in (0..8).rev() {
            if (data >> i) & 1 != 0 {
                sum ^= key;
            }
            key = if key & 1 != 0 {
                (key >> 1) ^ gen
            } else {
                key >> 1
            };
        }
    }
    sum
}

// ---------------------------------------------------------------------------
// malibu_surfband.c — Malibu Boats Surf Band remote
// ---------------------------------------------------------------------------
pub fn malibu_surfband(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    // Si443x default sync word, the preamble ends in either polarity.
    let pos = row.find_pattern(&[0x2d, 0xd4], 16).unwrap_or(row.bits);
    if pos >= row.bits {
        return Vec::new();
    }
    let pos = pos + 16;

    if row.bits.saturating_sub(pos) < 88 {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 11);
    if b[0] != 0x08 {
        return Vec::new();
    }
    if crc16(0x8005, 0x0000, &b) != 0 {
        return Vec::new();
    }

    if b[1] != b'B'
        || b[2] != b'U'
        || b[5] != b'O'
        || b[6] != b'N'
        || b[8] != b'\r'
        || b[3] != b[4]
        || b[3] != b[7]
    {
        return Vec::new();
    }

    let button = b[3];
    let button_name = match button {
        0x00 => "Release",
        0x01 => "Surf Left",
        0x02 => "Wedge Up",
        0x03 => "Volume Down",
        0x05 => "Wedge Down",
        0x07 => "Surf Right",
        0x08 => "Speed Up",
        0x0a => "Volume Up",
        0x0b => "Speed Down",
        0xaa => "Hold",
        _ => "Unknown",
    };

    vec![make("Malibu-SurfBand")
        .device(format!("{button:02x}"))
        .extra("button", format!("{button:02x}"))
        .extra("button_name", button_name)
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// marlec_solar.c — Marlec Solar iBoost+ sensors
// ---------------------------------------------------------------------------
pub fn marlec_solar(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 6] = [0xaa, 0xaa, 0xd3, 0x91, 0xd3, 0x91];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let start_pos = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(row.bits);
    if start_pos == row.bits {
        return Vec::new();
    }
    // sync(4) + preamble(4) + len(1) + data(1) + crc(2)
    if row.bits < 12 * 8 {
        return Vec::new();
    }

    let len = usize::from(get_byte(row, start_pos + PREAMBLE.len() * 8));
    if len > 105 {
        return Vec::new();
    }

    // arbitrary limit of 1 len byte + 105 data bytes + 2 bytes crc
    let mut frame = vec![0u8; 108];
    frame[0] = len as u8;
    let body = get_bytes(row, start_pos + (PREAMBLE.len() + 1) * 8, len + 2);
    frame[1..1 + len + 2].copy_from_slice(&body);

    let crc = crc16(0x8005, 0xffff, &frame[..len + 1]);
    if (u16::from(frame[len + 1]) << 8 | u16::from(frame[len + 2])) != crc {
        return Vec::new();
    }

    const SAVED_TODAY: u8 = 0xca;
    const SAVED_YESTERDAY: u8 = 0xcb;
    const SAVED_LAST_7: u8 = 0xcc;
    const SAVED_LAST_28: u8 = 0xcd;
    const SAVED_TOTAL: u8 = 0xce;

    let frame_type = frame[3];
    // boost time remaining (minutes)
    let boost_time = frame[6];
    let solar_off = frame[7];
    let tank_hot = frame[8];
    let battery_low = frame[13];
    let heating = i16::from_le_bytes([frame[17], frame[18]]);
    let import_val = i32::from_le_bytes([frame[19], frame[20], frame[21], frame[22]]);
    let saved_type = frame[25];
    let saved_val = i32::from_le_bytes([frame[26], frame[27], frame[28], frame[29]]);

    let is_data = frame_type == 0x22;

    let mut d = make("Marlec-Solar").device(hex_join(&frame[1..1 + len]));
    if is_data {
        d = d
            .extra("boost_time", boost_time.to_string())
            .extra("solar_off", solar_off.to_string())
            .extra("tank_hot", tank_hot.to_string())
            .extra("battery_low", battery_low.to_string())
            .extra("heating", heating.to_string())
            .extra("import_val", import_val.to_string());
        match saved_type {
            SAVED_TODAY => d = d.extra("saved_today", saved_val.to_string()),
            SAVED_YESTERDAY => d = d.extra("saved_yesterday", saved_val.to_string()),
            SAVED_LAST_7 => d = d.extra("saved_last_7", saved_val.to_string()),
            SAVED_LAST_28 => d = d.extra("saved_last_28", saved_val.to_string()),
            SAVED_TOTAL => d = d.extra("saved_total", saved_val.to_string()),
            _ => {}
        }
    }
    vec![d
        .extra("raw", hex_join(&frame[1..1 + len]))
        .extra("mic", "CRC")
        .raw(&frame[1..1 + len])]
}

// ---------------------------------------------------------------------------
// maverick_xr30.c — Maverick XR-30 BBQ sensor
// ---------------------------------------------------------------------------
pub fn maverick_xr30(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits != 104 {
        return Vec::new();
    }

    let shift = match get_byte(row, 0) {
        0x55 => 7,
        0xaa => 8,
        _ => return Vec::new(),
    };
    let b = get_bytes(row, shift, 12);
    if b[0] != 0xaa
        || b[1] != 0xaa
        || b[2] != 0xaa
        || b[3] != 0xd3
        || b[4] != 0x91
        || b[5] != 0xd3
        || b[6] != 0x91
    {
        return Vec::new();
    }

    let flags = (b[7] & 0xf0) >> 4;
    let temp1 = (u16::from(b[7] & 0x0f) << 6) | u16::from(b[8] & 0xfc) >> 2;
    let temp2 = (u16::from(b[8] & 0x03) << 8) | u16::from(b[9]);
    let digest = (u16::from(b[10]) << 8) | u16::from(b[11]);

    let temp1_c = f64::from(temp1) - 532.0;
    let temp2_c = f64::from(temp2) - 532.0;

    let status = match flags {
        0 => "default",
        5 => "init",
        _ => "unknown",
    };

    // digest is used to represent a session, so a reset or battery exchange
    // yields a new id.
    let id = lfsr_digest16(&b[7..10], 0x8810, 0x0d42) ^ digest;

    vec![make("Maverick-XR30")
        .device(id.to_string())
        .extra("status", status)
        .reading(IsmQuantity::TempC, temp1_c)
        .reading(IsmQuantity::TempC, temp2_c)
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// maverick_xr50.c — Maverick XR-50 BBQ sensor
// ---------------------------------------------------------------------------
pub fn maverick_xr50(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xd2, 0xaa, 0x2d, 0xd4];

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let msg_len = row.bits;
    let start_pos = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(msg_len);
    if start_pos >= msg_len {
        return Vec::new();
    }
    if msg_len - start_pos < 184 {
        return Vec::new();
    }

    let start_pos = start_pos + PREAMBLE.len() * 8;
    let b = get_bytes(row, start_pos, 23);

    if crc8(0x31, 0x00, &b) != 0 {
        return Vec::new();
    }

    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);

    let flags = |k: usize| (b[k] & 0xf0) >> 4;
    let temp_raw = |k: usize| (u16::from(b[k] & 0x0f) << 8) | u16::from(b[k + 1]);
    let high_raw = |k: usize| (u16::from(b[k]) << 4) | u16::from((b[k + 1] & 0xf0) >> 4);
    let low_raw = |k: usize| (u16::from(b[k] & 0x0f) << 8) | u16::from(b[k + 1]);

    let mut d = make("Maverick-XR50").device(format!("{id:04x}"));
    for probe in 0..4 {
        let base = 2 + probe * 5;
        let p_flags = flags(base);
        let p_temp_raw = temp_raw(base);
        let p_high_raw = high_raw(base + 2);
        let p_low_raw = low_raw(base + 3);
        let n = probe + 1;

        d = d.extra(format!("probe_{n}_flags"), format!("{p_flags:1x}"));
        if p_temp_raw != 0 {
            d = d.reading(IsmQuantity::TempC, (f64::from(p_temp_raw) - 500.0) * 0.1);
        }
        d = d
            .extra(
                format!("setpoint_high_{n}_C"),
                format!("{:.1}", (f64::from(p_high_raw) - 500.0) * 0.1),
            )
            .extra(
                format!("setpoint_low_{n}_C"),
                format!("{:.1}", (f64::from(p_low_raw) - 500.0) * 0.1),
            );
    }
    vec![d.extra("mic", "CRC").raw(&b)]
}

// ---------------------------------------------------------------------------
// mcpower_kinetic.c — McPower kinetic battery-less wall switch
// ---------------------------------------------------------------------------
pub fn mcpower_kinetic(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 2] = [0xaa, 0xaa];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    let pos = row.find_pattern(&PREAMBLE, 16).unwrap_or(row.bits);
    if pos >= row.bits {
        return Vec::new();
    }
    let pos = pos + 16;

    if row.bits.saturating_sub(pos) < 48 {
        return Vec::new();
    }

    let b = get_bytes(row, pos, 6);

    let crc = crc16(0x1021, 0xaa55, &b[..4]);
    let crc_recv = (u16::from(b[4]) << 8) | u16::from(b[5]);
    if crc != crc_recv {
        return Vec::new();
    }

    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let button_left = (b[2] >> 6) & 1;
    let button_right = (b[2] >> 5) & 1;
    let counter = b[2] & 0x0f;
    let flags = b[3];

    vec![make("McPower-Kinetic")
        .device(format!("{id:04x}"))
        .extra("button_left", button_left.to_string())
        .extra("button_right", button_right.to_string())
        .extra("counter", counter.to_string())
        .extra("flags", format!("{flags:02x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// mueller_hotrod.c — Mueller Hot Rod water meter
// ---------------------------------------------------------------------------
pub fn mueller_hotrod(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0xfe, 0xb1, 0x00];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];

    // 3 byte for the sync word + 9 byte for data = 96 bits in total, too
    // short if less.
    if row.bits < 96 {
        return Vec::new();
    }

    let pos = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(row.bits);
    if pos + 9 * 8 >= row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, pos + 24, 9);

    // poly 0x07, init 0x00, xorout 0x55
    let crc_calc = crc8(0x07, 0x00, &b[..8]) ^ 0x55;
    if crc_calc != b[8] {
        return Vec::new();
    }

    let id_str = hex_join(&b[..4]);

    // 7 nibbles BCD (28 bit) = volume_gal
    let volume = u32::from(b[4] >> 4) * 1_000_000
        + u32::from(b[4] & 0x0f) * 100_000
        + u32::from(b[5] >> 4) * 10_000
        + u32::from(b[5] & 0x0f) * 1_000
        + u32::from(b[6] >> 4) * 100
        + u32::from(b[6] & 0x0f) * 10
        + u32::from(b[7] >> 4);
    let flag = b[7] & 0x0f;

    vec![make("Mueller-HotRod")
        .device(id_str)
        .extra("volume_gal", volume.to_string())
        .extra("flag", format!("{flag:x}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// oregon_scientific_wmr500.c — Oregon Scientific WMR500 weather station
// ---------------------------------------------------------------------------
pub fn oregon_scientific_wmr500(bb: &BitBuffer) -> Vec<Decoded> {
    // preamble/sync, in the inverted domain.
    const PREAMBLE: [u8; 5] = [0x55, 0x2c, 0x6e, 0x2c, 0x6e];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let mut row = bb.rows[0].clone();
    row.invert();

    let row_len = row.bits;
    let pos = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(row_len);
    if pos >= row_len {
        return Vec::new();
    }
    let pos = pos + 40;
    if pos + 8 > row_len {
        return Vec::new();
    }

    let mut avail_bytes = (row_len - pos) / 8;
    if avail_bytes > 28 {
        avail_bytes = 28;
    }
    let b = get_bytes(&row, pos, avail_bytes);

    let len = b[0];
    let (total_bytes, crc_init) = match len {
        14 => (17usize, 0x4ed0u16),
        25 => (28usize, 0x1a4cu16),
        _ => return Vec::new(),
    };
    if avail_bytes < total_bytes {
        return Vec::new();
    }

    let crc_calc = crc16(0x8005, crc_init, &b[..total_bytes - 2]);
    let crc_msg = (u16::from(b[total_bytes - 2]) << 8) | u16::from(b[total_bytes - 1]);
    if crc_calc != crc_msg {
        return Vec::new();
    }

    // Short message: no temperature/humidity payload decoded.
    if len == 14 {
        return Vec::new();
    }

    let device_id = (u16::from(b[8]) << 8) | u16::from(b[9]);

    let humidity = 208 - i32::from(b[16]);
    if !(0..=100).contains(&humidity) {
        return Vec::new();
    }
    let temperature_c = (f64::from(b[14]) - 169.0) * 0.7;

    vec![make("Oregon-WMR500")
        .device(format!("{device_id:04x}"))
        .reading(IsmQuantity::TempC, temperature_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CRC")
        .raw(&b[..total_bytes])]
}

// ---------------------------------------------------------------------------
// rfm69_lowpowerlab_moteino.c — RFM69 LowPowerLab Moteino board
// ---------------------------------------------------------------------------
pub fn rfm69_lowpowerlab_moteino(bb: &BitBuffer) -> Vec<Decoded> {
    const LENGTH_POS: usize = 5;
    const DST_ID_POS: usize = 6;
    const SRC_ID_POS: usize = 7;
    const DATA_START_POS: usize = 9;
    const HEADER_LENGTH: usize = 6;
    const MAX_LENGTH: usize = 65;
    const BUF_LENGTH: usize = 72;

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let posn = row.find_pattern(&[0x2d], 8).unwrap_or(row.bits);
    if !(24..=28).contains(&posn) {
        return Vec::new();
    }

    // Extract the full aligned buffer, including the 3 bytes before the sync.
    let message = get_bytes(row, posn - 24, BUF_LENGTH);

    let payload_len = usize::from(message[LENGTH_POS]);

    // The length byte and payload must fit the payload buffer, the CRC must
    // fit the message buffer.
    if payload_len + 1 > MAX_LENGTH || HEADER_LENGTH + payload_len + 2 > BUF_LENGTH {
        return Vec::new();
    }
    if posn - 24 + (HEADER_LENGTH + payload_len + 2) * 8 > row.bits {
        return Vec::new();
    }

    let payload = get_bytes(row, posn + 16, payload_len + 1);

    // Found the polynomial values in an old Semtech application note.
    let crc = !crc16(0x1021, 0x1d0f, &payload);
    if (crc >> 8) as u8 != message[HEADER_LENGTH + payload_len]
        || (crc & 0x00ff) as u8 != message[HEADER_LENGTH + payload_len + 1]
    {
        return Vec::new();
    }

    if message[SRC_ID_POS] == 0x02 {
        let node_id = message[DST_ID_POS];
        let gateway_id = message[SRC_ID_POS];

        // `%.30s` from the data start: stop at the first NUL, at most 30 bytes.
        let msg_bytes: Vec<u8> = message[DATA_START_POS..]
            .iter()
            .take(30)
            .copied()
            .take_while(|b| *b != 0)
            .collect();
        let msg = String::from_utf8_lossy(&msg_bytes).into_owned();

        return vec![make("Moteino-RFM69")
            .device(node_id.to_string())
            .extra("gateway_id", gateway_id.to_string())
            .extra("msg", msg)
            .extra("mic", "CRC")
            .raw(&message)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// silver_spring_mesh.c — Silver Spring Networks mesh endpoint
// ---------------------------------------------------------------------------

const SSN_PREAMBLE_BITLEN: usize = 32; /* "aa aa" + 16-bit sync */
const SSN_PHR_BYTELEN: usize = 3;
const SSN_FCS_BYTELEN: usize = 4;
const SSN_MAX_BYTELEN: usize = 512;

/// CRC-32/MPEG-2: poly 0x04c11db7, init 0xffffffff, no final XOR, MSB-first.
fn ssn_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &d in data {
        crc ^= u32::from(d) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 8-bit additive scrambler x^8+x^4+x^3+x^2+1 (tap 0x8e), output bit 7,
/// keystream applied MSB-first.
fn ssn_descramble(buf: &mut [u8], seed: u8) {
    let mut reg = seed;
    for byte in buf.iter_mut() {
        let mut k = 0u8;
        for _ in 0..8 {
            k = (k << 1) | ((reg >> 7) & 1);
            let mut t = reg & 0x8e;
            t ^= t >> 4;
            t ^= t >> 2;
            t ^= t >> 1;
            reg = (reg << 1) | (t & 1);
        }
        *byte ^= k;
    }
}

/// Append, clamping at `cap` bytes like the upstream `snprintf` wrapper.
fn ssn_push(out: &mut String, cap: usize, text: &str) {
    if out.len() >= cap {
        return;
    }
    let room = cap - out.len();
    if text.len() <= room {
        out.push_str(text);
    } else {
        out.push_str(&text[..room]);
    }
}

/// Fields decoded from established (or best-evidence-candidate) TLVs while
/// walking one PSDU's TLV stream.
#[derive(Default)]
struct SsnExtras {
    seen_dll2: bool,
    seen_dll4: bool,
    seen_dll9: bool,
    seen_mpdu: bool,

    have_seq: bool,
    retry: u16,
    frag_more: u16,
    frag_num: u16,
    seq_num: u16,

    have_fet: bool,
    fet: u16,

    have_rssi: bool,
    rssi: i16,

    have_cli: bool,
    cli_tx_pri: u32,
    cli_tx_time: u32,
    cli_rx_pri: u32,
    cli_rx_time: u32,

    have_sync: bool,
    sync_channel: u8,

    routes: String,
    ipv6: String,
}

/// Route advertisement object: version/type(1, always 0x21) | max-hop(1) |
/// prefix/control(2) | network address(16) | egress EUI-64(8) |
/// descriptor(8) | next-hop EUI-64 * count. Returns bytes consumed, or 0.
fn ssn_append_route(buf: &[u8], o: usize, out: &mut String, cap: usize) -> usize {
    let len = buf.len();
    if o + 36 > len || buf[o] != 0x21 {
        return 0;
    }
    let count = usize::from(buf[o + 28]);
    let total = 36 + 8 * count;
    if o + total > len {
        return 0;
    }
    let path_cost = (u32::from(buf[o + 32]) << 8) | u32::from(buf[o + 33]);
    let link_cost = (u32::from(buf[o + 34]) << 8) | u32::from(buf[o + 35]);

    let lead = if out.is_empty() { "" } else { "; " };
    ssn_push(
        out,
        cap,
        &format!(
            "{lead}hop<={} cost={path_cost}/{link_cost} egress=",
            buf[o + 1]
        ),
    );
    for k in 0..8 {
        ssn_push(out, cap, &format!("{:02x}", buf[o + 20 + k]));
    }
    for n in 0..count {
        ssn_push(out, cap, " next=");
        for k in 0..8 {
            ssn_push(out, cap, &format!("{:02x}", buf[o + 36 + 8 * n + k]));
        }
    }
    total
}

fn ssn_parse_routes(buf: &[u8]) -> String {
    let mut out = String::new();
    let mut o = 0usize;
    while o < buf.len() {
        let used = ssn_append_route(buf, o, &mut out, 384);
        if used == 0 {
            break;
        }
        o += used;
    }
    out
}

/// 16-bit Internet checksum folding helper.
fn ssn_ip_sum(mut sum: u32, data: &[u8]) -> u32 {
    let mut i = 0usize;
    while i + 1 < data.len() {
        sum += (u32::from(data[i]) << 8) | u32::from(data[i + 1]);
        i += 2;
    }
    if i < data.len() {
        sum += u32::from(data[i]) << 8;
    }
    sum
}

/// IPv6 (40-byte header) + UDP datagram.
fn ssn_parse_ipv6(p: &[u8]) -> String {
    let mut out = String::new();
    if p.len() < 40 {
        return out;
    }
    let plen = (usize::from(p[4]) << 8) | usize::from(p[5]);
    let next_hdr = p[6];
    let src = &p[8..24];
    let dst = &p[24..40];
    if 40 + plen > p.len() {
        return out;
    }
    let body = &p[40..40 + plen];

    ssn_push(&mut out, 256, "[");
    for i in (0..16).step_by(2) {
        let sep = if i > 0 { ":" } else { "" };
        ssn_push(
            &mut out,
            256,
            &format!("{sep}{:02x}{:02x}", src[i], src[i + 1]),
        );
    }
    ssn_push(&mut out, 256, "] -> [");
    for i in (0..16).step_by(2) {
        let sep = if i > 0 { ":" } else { "" };
        ssn_push(
            &mut out,
            256,
            &format!("{sep}{:02x}{:02x}", dst[i], dst[i + 1]),
        );
    }
    ssn_push(&mut out, 256, "]");

    if next_hdr == 17 && plen >= 8 {
        let sport = (usize::from(body[0]) << 8) | usize::from(body[1]);
        let dport = (usize::from(body[2]) << 8) | usize::from(body[3]);
        let ulen = (usize::from(body[4]) << 8) | usize::from(body[5]);
        if ulen <= plen {
            let mut sum = 17u32; // zero-padded next-header octet
            sum += ulen as u32;
            sum = ssn_ip_sum(sum, src);
            sum = ssn_ip_sum(sum, dst);
            sum = ssn_ip_sum(sum, &body[..ulen]);
            while sum >> 16 != 0 {
                sum = (sum & 0xffff) + (sum >> 16);
            }
            let cksum_ok = sum & 0xffff == 0xffff;
            ssn_push(
                &mut out,
                256,
                &format!(
                    " {sport}->{dport} len={ulen} cksum={}",
                    if cksum_ok { "ok" } else { "bad" }
                ),
            );
            if dport == 648 && ulen >= 14 {
                let mgmt_len = (usize::from(body[12]) << 8) | usize::from(body[13]);
                ssn_push(&mut out, 256, &format!(" mgmt_len={mgmt_len}"));
            }
        }
    }
    out
}

/// MPDU type 16 payload: route objects, or a common network header wrapping
/// route objects (protocol id 3) or an IPv6 datagram (protocol id 6).
fn ssn_parse_mpdu16(v: &[u8], extras: &mut SsnExtras) {
    if v.is_empty() {
        return;
    }
    if v[0] == 0x21 {
        extras.routes = ssn_parse_routes(v);
        return;
    }
    if v.len() < 4 {
        return;
    }
    let pid = v[0] & 0x0f;
    let addr_cnt = usize::from(v[3] & 0x3f);
    let hdr_len = 4 + 8 * addr_cnt;
    if hdr_len > v.len() {
        return;
    }
    let payload = &v[hdr_len..];
    if pid == 3 {
        extras.routes = ssn_parse_routes(payload);
    } else if pid == 6 {
        extras.ipv6 = ssn_parse_ipv6(payload);
    }
}

/// Append one TLV's "D<type>/<len>" or "M<type>/<len>" notation, recursing
/// once for the nested TLV that MPDU type 17 always carries. Returns the bytes
/// the record occupies plus its type/namespace.
fn ssn_append_tlv(
    psdu: &[u8],
    len: usize,
    i: usize,
    out: &mut String,
    cap: usize,
    extras: Option<&mut SsnExtras>,
) -> Option<(usize, u32, bool)> {
    if i + 2 > len {
        return None;
    }
    let h0 = psdu[i];
    let h1 = psdu[i + 1];
    let is_mpdu = h0 & 0x80 != 0;
    let ty = if is_mpdu {
        u32::from(h0 >> 3)
    } else {
        (u32::from(h0) << 1) | u32::from(h1 >> 7)
    };
    let vlen = if is_mpdu {
        (usize::from(h0 & 0x07) << 8) | usize::from(h1)
    } else {
        usize::from(h1 & 0x7f)
    };
    if i + 2 + vlen > len {
        return None;
    }
    let val = &psdu[i + 2..i + 2 + vlen];

    let sep = if out.is_empty() { "" } else { " " };
    ssn_push(
        out,
        cap,
        &format!("{sep}{}{ty}/{vlen}", if is_mpdu { "M" } else { "D" }),
    );

    if is_mpdu && ty == 17 && vlen > 0 {
        ssn_push(out, cap, "{");
        let _ = ssn_append_tlv(psdu, i + 2 + vlen, i + 2, out, cap, None);
        ssn_push(out, cap, "}");
    }

    if let Some(e) = extras {
        if is_mpdu {
            e.seen_mpdu = true;
            if ty == 16 {
                ssn_parse_mpdu16(val, e);
            }
        } else {
            match ty {
                2 => {
                    e.seen_dll2 = true;
                    if vlen == 3 {
                        let raw =
                            (u32::from(val[0]) << 16) | (u32::from(val[1]) << 8) | u32::from(val[2]);
                        e.have_cli = true;
                        e.cli_tx_pri = (raw >> 21) & 0x7;
                        e.cli_tx_time = (raw >> 12) & 0x1ff;
                        e.cli_rx_pri = (raw >> 9) & 0x7;
                        e.cli_rx_time = raw & 0x1ff;
                    }
                }
                4 => {
                    e.seen_dll4 = true;
                    if vlen == 2 {
                        let raw = (u16::from(val[0]) << 8) | u16::from(val[1]);
                        e.have_seq = true;
                        e.retry = (raw >> 15) & 1;
                        e.frag_more = (raw >> 14) & 1;
                        e.frag_num = (raw >> 10) & 0xf;
                        e.seq_num = raw & 0x3ff;
                    }
                }
                9 => {
                    e.seen_dll9 = true;
                    if vlen == 1 {
                        e.have_rssi = true;
                        e.rssi = i16::from(val[0] as i8);
                    }
                }
                1 => {
                    if vlen == 2 {
                        e.have_fet = true;
                        e.fet = (u16::from(val[0]) << 8) | u16::from(val[1]);
                    }
                }
                8 => {
                    if vlen == 5 {
                        e.have_sync = true;
                        e.sync_channel = val[4];
                    }
                }
                _ => {}
            }
        }
    }

    Some((2 + vlen, ty, !is_mpdu))
}

/// Walk the DLL/MPDU TLV stream that follows FCTRL and the address(es).
fn ssn_parse_tlvs(psdu: &[u8], start: usize, extras: &mut SsnExtras) -> String {
    let psdu_len = psdu.len();
    let mut out = String::new();
    let mut i = start;
    let mut saw_crc_marker = false;

    while i < psdu_len {
        let Some((used, ty, is_dll)) =
            ssn_append_tlv(psdu, psdu_len, i, &mut out, 256, Some(&mut *extras))
        else {
            break;
        };
        i += used;

        if is_dll && ty == 6 {
            saw_crc_marker = true;
            continue;
        }
        if is_dll && ty == 5 {
            if i < psdu_len {
                ssn_push(&mut out, 256, &format!(" +{}B", psdu_len - i));
            }
            return out;
        }
    }

    if saw_crc_marker && i + 4 == psdu_len {
        let want = (u32::from(psdu[i]) << 24)
            | (u32::from(psdu[i + 1]) << 16)
            | (u32::from(psdu[i + 2]) << 8)
            | u32::from(psdu[i + 3]);
        let got = ssn_crc32(&psdu[..i]);
        let sep = if out.is_empty() { "" } else { " " };
        ssn_push(
            &mut out,
            256,
            &format!("{sep}:{}", if got == want { "ok" } else { "bad" }),
        );
    } else if i < psdu_len {
        let sep = if out.is_empty() { "" } else { " " };
        ssn_push(&mut out, 256, &format!("{sep}+{}B", psdu_len - i));
    }
    out
}

/// Classify the link-layer role from FCTRL and the TLV types seen.
fn ssn_classify_link(fctrl: u8, extras: &SsnExtras) -> &'static str {
    if fctrl == 2 {
        return "broadcast";
    }
    if fctrl == 3 {
        return "poll";
    }
    if fctrl == 1 {
        if extras.seen_dll4 || extras.seen_mpdu {
            return "data";
        }
        if extras.seen_dll2 {
            return "poll_ack";
        }
        if extras.seen_dll9 {
            return "data_ack";
        }
    }
    ""
}

pub fn silver_spring_mesh(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 4] = [0xaa, 0xaa, 0x18, 0xbf];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let mut work = bb.rows[0].clone();

    let mut pos = work
        .find_pattern(&SYNC, SSN_PREAMBLE_BITLEN)
        .unwrap_or(work.bits);
    if pos >= work.bits {
        work.invert();
        pos = work
            .find_pattern(&SYNC, SSN_PREAMBLE_BITLEN)
            .unwrap_or(work.bits);
        if pos >= work.bits {
            return Vec::new();
        }
    }

    // The byte-aligned canonical frame begins at the LAST bit of the matched
    // sync and is the bit-complement of the matched buffer from there.
    let frame_start = pos + SSN_PREAMBLE_BITLEN - 1;

    let avail_bits = work.bits - frame_start;
    if avail_bits < (SSN_PHR_BYTELEN + SSN_FCS_BYTELEN) * 8 {
        return Vec::new();
    }

    let mut avail_bytes = avail_bits / 8;
    if avail_bytes > SSN_MAX_BYTELEN {
        avail_bytes = SSN_MAX_BYTELEN;
    }
    // The canonical frame is the bit-complement of what was matched; invert
    // once more so extraction yields canonical bytes directly.
    work.invert();
    let frame = get_bytes(&work, frame_start, avail_bytes);

    if frame[1] & 0xf8 != 0 {
        return Vec::new();
    }

    let channel = frame[0];
    let psdu_len = (usize::from(frame[1] & 0x07) << 8) | usize::from(frame[2]);
    let frame_len = SSN_PHR_BYTELEN + psdu_len + SSN_FCS_BYTELEN;
    if psdu_len < 1 || frame_len > avail_bytes {
        return Vec::new();
    }

    // Descramble PSDU+FCS and verify CRC-32 by recovering the per-hop seed.
    let scr_len = psdu_len + SSN_FCS_BYTELEN;
    let mut seed_found: Option<u8> = None;
    let mut psdu = vec![0u8; scr_len];
    for seed in 1u16..256 {
        psdu.copy_from_slice(&frame[SSN_PHR_BYTELEN..SSN_PHR_BYTELEN + scr_len]);
        ssn_descramble(&mut psdu, seed as u8);
        let fcs = (u32::from(psdu[psdu_len]) << 24)
            | (u32::from(psdu[psdu_len + 1]) << 16)
            | (u32::from(psdu[psdu_len + 2]) << 8)
            | u32::from(psdu[psdu_len + 3]);
        if ssn_crc32(&psdu[..psdu_len]) == fcs {
            seed_found = Some(seed as u8);
            break;
        }
    }
    let Some(seed) = seed_found else {
        return Vec::new();
    };

    let psdu_str = hex_join(&psdu[..psdu_len]);

    // FCTRL (first PSDU byte): bit 0 selects a destination EUI-64, bit 1 a
    // source EUI-64; when both are present, destination precedes source.
    let fctrl = psdu[0];
    let mut addr_off = 1usize;
    let mut dst_str = String::new();
    let mut src_str = String::new();
    if fctrl & 0x01 != 0 && addr_off + 8 <= psdu_len {
        dst_str = hex_join(&psdu[addr_off..addr_off + 8]);
        addr_off += 8;
    }
    if fctrl & 0x02 != 0 && addr_off + 8 <= psdu_len {
        src_str = hex_join(&psdu[addr_off..addr_off + 8]);
        addr_off += 8;
    }

    let mut extras = SsnExtras::default();
    let tlv_str = ssn_parse_tlvs(&psdu[..psdu_len], addr_off, &mut extras);
    let link = ssn_classify_link(fctrl, &extras);

    let device = if !src_str.is_empty() {
        src_str.clone()
    } else {
        dst_str.clone()
    };

    let mut d = make("SilverSpring-Mesh").device(device);
    if !dst_str.is_empty() {
        d = d.extra("dst_id", dst_str);
    }
    if !src_str.is_empty() {
        d = d.extra("src_id", src_str);
    }
    d = d
        .extra("channel", channel.to_string())
        .extra("seed", format!("{seed:02x}"))
        .extra("len", psdu_len.to_string());
    if !link.is_empty() {
        d = d.extra("link", link);
    }
    if extras.have_seq {
        d = d
            .extra("seq_num", extras.seq_num.to_string())
            .extra("frag_num", extras.frag_num.to_string())
            .extra("frag_more", extras.frag_more.to_string())
            .extra("retry", extras.retry.to_string());
    }
    if extras.have_fet {
        d = d.extra("fet", extras.fet.to_string());
    }
    if extras.have_rssi {
        d = d.extra("rssi", extras.rssi.to_string());
    }
    if extras.have_cli {
        d = d
            .extra("cli_tx_pri", extras.cli_tx_pri.to_string())
            .extra("cli_tx_time", extras.cli_tx_time.to_string())
            .extra("cli_rx_pri", extras.cli_rx_pri.to_string())
            .extra("cli_rx_time", extras.cli_rx_time.to_string());
    }
    if extras.have_sync {
        d = d.extra("sync_channel", extras.sync_channel.to_string());
    }
    if !extras.routes.is_empty() {
        d = d.extra("routes", extras.routes);
    }
    if !extras.ipv6.is_empty() {
        d = d.extra("ipv6", extras.ipv6);
    }
    if !tlv_str.is_empty() {
        d = d.extra("tlvs", tlv_str);
    }
    vec![d
        .extra("data", psdu_str)
        .extra("mic", "CRC")
        .raw(&psdu[..psdu_len])]
}

// ---------------------------------------------------------------------------
// simplisafe_gen3.c — SimpliSafe Gen 3 Home Security System
// ---------------------------------------------------------------------------
pub fn simplisafe_gen3(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0x93, 0x0b, 0x51, 0xde];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let bitpos = row
        .find_pattern(&PREAMBLE, 32)
        .map_or(row.bits, |pos| pos + 32);
    if bitpos >= row.bits {
        return Vec::new();
    }

    // a row needs to have at least 1+21+2 bytes
    if bitpos + 24 * 8 > row.bits {
        return Vec::new();
    }

    let b = get_bytes(row, bitpos, 27);

    // The row must start with length indicator of 21, 22, or 24.
    if b[0] != 0x15 && b[0] != 0x16 && b[0] != 0x18 {
        return Vec::new();
    }

    let len = usize::from(b[0]);
    let msg_type = b[1];
    let id = (u32::from(b[2]) << 24)
        | (u32::from(b[3]) << 16)
        | (u32::from(b[4]) << 8)
        | u32::from(b[5]);
    // note: little endian
    let ctr = (u32::from(b[8]) << 16) | (u32::from(b[7]) << 8) | u32::from(b[6]);
    let cmac = (u32::from(b[9]) << 24)
        | (u32::from(b[10]) << 16)
        | (u32::from(b[11]) << 8)
        | u32::from(b[12]);
    let encr = hex_join(&b[13..13 + (len - 12)]);

    let chk = crc16(0x8005, 0xffff, &b[..len + 3]);
    if chk != 0 {
        return Vec::new();
    }

    vec![make("SimpliSafe-Gen3")
        .device(format!("{id:08x}"))
        .extra("msg_type", format!("{msg_type:02x}"))
        .extra("ctr", format!("{ctr:06x}"))
        .extra("cmac", format!("{cmac:08x}"))
        .extra("encr", encr)
        .extra("mic", "CRC")
        .raw(&b[..len + 3])]
}

// ---------------------------------------------------------------------------
// thermopro_tp28b.c — ThermoPro TP28b meat thermometer
// ---------------------------------------------------------------------------
/// Convert BCD encoded temp to float.
fn bcd2float(lo: u8, hi: u8) -> f64 {
    f64::from(hi >> 4) * 100.0
        + f64::from(hi & 0x0f) * 10.0
        + f64::from(lo >> 4)
        + f64::from(lo & 0x0f) * 0.1
}

pub fn thermopro_tp28b(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xd2, 0xaa, 0x2d, 0xd4];

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let msg_len = row.bits;
    if msg_len < 240 || msg_len > 451 {
        return Vec::new();
    }

    let offset = row.find_pattern(&PREAMBLE, 32).unwrap_or(msg_len);
    if offset >= msg_len {
        return Vec::new();
    }
    let offset = offset + 32;

    let b = get_bytes(row, offset, 18);

    let sum = add_bytes(&b[..16]) as u8;
    if sum.wrapping_sub(b[16]) != 0 {
        return Vec::new();
    }

    let id = (u16::from(b[15])) | (u16::from(b[14]) << 8);
    let flags = (u16::from(b[13])) | (u16::from(b[12]) << 8);
    let p1_temp = bcd2float(b[0], b[1]);
    let p1_set_hi = bcd2float(b[2], b[3]);
    let p1_set_lo = bcd2float(b[4], b[5]);
    let p2_temp = bcd2float(b[6], b[7]);
    let p2_set_hi = bcd2float(b[8], b[9]);
    let p2_set_lo = bcd2float(b[10], b[11]);

    vec![make("ThermoPro-TP28b")
        .device(format!("{id:04x}"))
        .reading(IsmQuantity::TempC, p1_temp)
        .extra("alarm_high_1_C", format!("{p1_set_hi:.1}"))
        .extra("alarm_low_1_C", format!("{p1_set_lo:.1}"))
        .reading(IsmQuantity::TempC, p2_temp)
        .extra("alarm_high_2_C", format!("{p2_set_hi:.1}"))
        .extra("alarm_low_2_C", format!("{p2_set_lo:.1}"))
        .extra("flags", format!("{flags:04x}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// thermopro_tp82xb.c — ThermoPro TP828B / TP829B meat thermometers
// ---------------------------------------------------------------------------
pub fn thermopro_tp828b(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0x55, 0x2d, 0xd4]; // 0xd2 removed to increase success

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let msg_len = row.bits;
    if msg_len > 280 {
        return Vec::new();
    }

    let offset = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(msg_len);
    if offset >= msg_len {
        return Vec::new();
    }
    if msg_len - offset < 96 {
        return Vec::new();
    }
    let offset = offset + PREAMBLE.len() * 8;

    let b = get_bytes(row, offset, 12);

    // Checksum is a Galois bit reflect and byte reflect.
    let mut b_reflect = [0u8; 11];
    for p in (0..=10).rev() {
        b_reflect[10 - p] = b[p];
    }
    let checksum = lfsr_digest8(&b_reflect, 0x98, 0x16) ^ 0xac;
    if checksum != b[11] {
        return Vec::new();
    }

    let id = b[0];
    let display_u = (b[1] & 0xf0) >> 4;
    let flags = b[1] & 0x0f;
    let p1_raw = (u16::from(b[2]) << 4) | u16::from((b[3] & 0xf0) >> 4);
    let p1_lo_raw = (u16::from(b[3] & 0x0f) << 8) | u16::from(b[4]);
    let p1_hi_raw = (u16::from(b[5]) << 4) | u16::from((b[6] & 0xf0) >> 4);
    let p2_raw = (u16::from(b[6] & 0x0f) << 8) | u16::from(b[7]);
    let p2_lo_raw = (u16::from(b[8]) << 4) | u16::from((b[9] & 0xf0) >> 4);
    let p2_hi_raw = (u16::from(b[9] & 0x0f) << 8) | u16::from(b[10]);

    let mut d = make("ThermoPro-TP828b").device(format!("{id:02x}"));
    match display_u {
        0x2 => d = d.extra("display_u", "Fahrenheit"),
        0x0 => d = d.extra("display_u", "Celsius"),
        _ => {}
    }
    // 0xedd means no probe, 0xeaa means no LO setpoint.
    if p1_raw != 0xedd {
        d = d.reading(IsmQuantity::TempC, (f64::from(p1_raw) - 500.0) * 0.1);
    }
    if p1_lo_raw != 0xeaa {
        d = d.extra(
            "temperature_1_LO_C",
            format!("{:.1}", (f64::from(p1_lo_raw) - 500.0) * 0.1),
        );
    }
    d = d.extra(
        "temperature_1_HI_C",
        format!("{:.1}", (f64::from(p1_hi_raw) - 500.0) * 0.1),
    );
    if p2_raw != 0xedd {
        d = d.reading(IsmQuantity::TempC, (f64::from(p2_raw) - 500.0) * 0.1);
    }
    if p2_lo_raw != 0xeaa {
        d = d.extra(
            "temperature_2_LO_C",
            format!("{:.1}", (f64::from(p2_lo_raw) - 500.0) * 0.1),
        );
    }
    vec![d
        .extra(
            "temperature_2_HI_C",
            format!("{:.1}", (f64::from(p2_hi_raw) - 500.0) * 0.1),
        )
        .extra("flags", format!("{flags:01x}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

pub fn thermopro_tp829b(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0x55, 0x2d, 0xd4]; // 0xd2 removed to increase success

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let msg_len = row.bits;
    if msg_len > 260 {
        return Vec::new();
    }

    let offset = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(msg_len);
    if offset >= msg_len {
        return Vec::new();
    }
    if msg_len - offset < 96 {
        return Vec::new();
    }
    let offset = offset + PREAMBLE.len() * 8;

    let b = get_bytes(row, offset, 9);

    // Exclude a ThermoPro TX-7B conflict.
    if b[5] == 0xaa && b[6] == 0x55 && b[7] == 0xaa && b[8] == 0 {
        return Vec::new();
    }

    // Checksum is a Galois bit reflect and byte reflect.
    let mut b_reflect = [0u8; 8];
    for p in (0..=7).rev() {
        b_reflect[7 - p] = b[p];
    }
    let checksum = lfsr_digest8(&b_reflect, 0x98, 0x55);
    if checksum != b[8] {
        return Vec::new();
    }

    let id = b[0];
    let display_u = (b[1] & 0xf0) >> 4;
    let flags = b[1] & 0x0f;
    let p1_raw = (u16::from(b[2]) << 4) | u16::from((b[3] & 0xf0) >> 4);
    let p2_raw = (u16::from(b[3] & 0x0f) << 8) | u16::from(b[4]);
    let p3_raw = (u16::from(b[5]) << 4) | u16::from((b[6] & 0xf0) >> 4);
    let p4_raw = (u16::from(b[6] & 0x0f) << 8) | u16::from(b[7]);

    let mut d = make("ThermoPro-TP829b").device(format!("{id:02x}"));
    match display_u {
        0x2 => d = d.extra("display_u", "Fahrenheit"),
        0x0 => d = d.extra("display_u", "Celsius"),
        _ => {}
    }
    // 0xedd means no probe.
    for raw in [p1_raw, p2_raw, p3_raw, p4_raw] {
        if raw != 0xedd {
            d = d.reading(IsmQuantity::TempC, (f64::from(raw) - 500.0) * 0.1);
        }
    }
    vec![d
        .extra("flags", format!("{flags:01x}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// thermopro_tp86xb.c — ThermoPro TempSpike XR TP862b / TP863b
// ---------------------------------------------------------------------------
pub fn thermopro_tp86xb(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xd2, 0x55, 0x2d, 0xd4];

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let msg_len = row.bits;
    if msg_len < 165 || msg_len > 173 {
        return Vec::new();
    }

    let offset = row.find_pattern(&PREAMBLE, 32).unwrap_or(msg_len);
    if offset >= msg_len {
        return Vec::new();
    }
    let offset = offset + 32;
    let payload_len = msg_len - offset;
    if payload_len < 72 {
        return Vec::new();
    }

    let b = get_bytes(row, offset, 9);

    // Validate Checksum format: bytes 7 and 8 must not share common 1-bits.
    if b[7] & b[8] != 0 {
        return Vec::new();
    }

    // Validate Checksum A: CRC-8 (poly 0x07, init 0x00, final XOR 0xdb).
    let calc_crc = crc8(0x07, 0x00, &b[..7]) ^ 0xdb;
    if calc_crc != b[7] {
        return Vec::new();
    }

    let id = b[0];
    let is_white = (b[1] & 0x10) >> 4;
    let is_docked = (b[1] & 0x40) >> 6;
    let internal_raw = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);
    let ambient_raw = (u16::from(b[3] & 0x0f) << 8) | u16::from(b[4]);
    let is_probe = (b[6] & 0x0c) == 0x0c;
    let is_booster = (b[5] & 0xc0) == 0xc0;
    let probe_battery = (b[6] & 0x30) >> 4;
    let booster_battery = b[6] & 0x03;

    let internal_c = (f64::from(internal_raw) - 500.0) * 0.1;
    let ambient_c = (f64::from(ambient_raw) - 500.0) * 0.1;

    let mut d = make("ThermoPro-TempSpikeXR")
        .device(format!("{id:02x}"))
        .extra("color", if is_white != 0 { "white" } else { "black" });
    if is_docked != 0 {
        d = d.extra("is_docked", is_docked.to_string());
    }
    d = d
        .reading(IsmQuantity::TempC, internal_c)
        .reading(IsmQuantity::TempC, ambient_c);
    if is_probe {
        d = d
            .extra("is_probe", "1")
            .extra("probe_batery", probe_battery.to_string());
    }
    if is_booster {
        d = d
            .extra("is_booster", "1")
            .extra("booster_battery", booster_battery.to_string());
    }
    vec![d.extra("mic", "CRC").raw(&b)]
}

// ---------------------------------------------------------------------------
// thermopro_tx7b.c — ThermoPro TX-7B outdoor thermometer hygrometer
// ---------------------------------------------------------------------------
pub fn thermopro_tx7b(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 3] = [0x55, 0x2d, 0xd4]; // 0xd2 removed to increase success

    if bb.rows.len() > 1 {
        return Vec::new();
    }
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let msg_len = row.bits;
    if msg_len > 260 {
        return Vec::new();
    }

    let offset = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(msg_len);
    if offset >= msg_len {
        return Vec::new();
    }
    if msg_len - offset < 96 {
        return Vec::new();
    }
    let offset = offset + PREAMBLE.len() * 8;

    let b = get_bytes(row, offset, 9);

    // Checksum is a Galois bit reflect and byte reflect.
    let checksum = lfsr_digest8_reverse(&b[..8], 0x98, 0x25);
    if checksum != b[8] {
        return Vec::new();
    }

    let id = b[0];
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let low_bat = b[1] >> 7;
    let tx_button = (b[1] & 0x40) >> 6;
    let flags = b[1] & 0x0f;
    let temp_raw = (u16::from(b[2]) << 4) | u16::from((b[3] & 0xf0) >> 4);
    let humidity = b[4];
    let temp = (f64::from(temp_raw) - 400.0) * 0.1;

    vec![make("ThermoPro-TX7B")
        .device(format!("{id:02x}"))
        .extra("battery_ok", bool_int(low_bat == 0))
        .extra("button", tx_button.to_string())
        .extra("channel", channel.to_string())
        .extra("flags", format!("{flags:04b}"))
        .reading(IsmQuantity::TempC, temp)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// typhur_sync_gold.c — Typhur Sync Gold meat thermometer probe
// ---------------------------------------------------------------------------
pub fn typhur_sync_gold(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC: [u8; 2] = [0x57, 0x54];
    const PAYLOAD_LEN: usize = 24;

    for row in &bb.rows {
        let pos = row.find_pattern(&SYNC, 16).unwrap_or(row.bits);
        if pos >= row.bits {
            continue;
        }
        let pos = pos + 16;

        if row.bits - pos < PAYLOAD_LEN * 8 {
            continue;
        }

        let b = get_bytes(row, pos, PAYLOAD_LEN);

        let crc = crc16(0x8005, 0x0000, &b[..22]);
        let crc_recv = (u16::from(b[22]) << 8) | u16::from(b[23]);
        if crc != crc_recv {
            continue;
        }

        let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let in_base = (b[4] & 0x08) != 0;
        let temp_1_c = f64::from(u16::from_le_bytes([b[6], b[7]])) * 0.01;
        let temp_2_c = f64::from(u16::from_le_bytes([b[8], b[9]])) * 0.01;
        let temp_3_c = f64::from(u16::from_le_bytes([b[10], b[11]])) * 0.01;
        let temp_4_c = f64::from(u16::from_le_bytes([b[12], b[13]])) * 0.01;
        let temp_5_c = f64::from(u16::from_le_bytes([b[14], b[15]])) * 0.01;
        let ambient_c = f64::from(u16::from_le_bytes([b[16], b[17]])) * 0.1;
        let battery_v = f64::from(u16::from_le_bytes([b[18], b[19]])) * 0.01;
        let counter = u16::from(b[20]) | (u16::from(b[21]) << 8);

        return vec![make("Typhur-SyncGold")
            .device(format!("{id:06x}"))
            .extra("in_base", bool_int(in_base))
            .extra("counter", counter.to_string())
            .reading(IsmQuantity::BatteryVolts, battery_v)
            .reading(IsmQuantity::TempC, temp_1_c)
            .reading(IsmQuantity::TempC, temp_2_c)
            .reading(IsmQuantity::TempC, temp_3_c)
            .reading(IsmQuantity::TempC, temp_4_c)
            .reading(IsmQuantity::TempC, temp_5_c)
            .reading(IsmQuantity::TempC, ambient_c)
            .extra("mic", "CRC")
            .raw(&b)];
    }

    Vec::new()
}

// ---------------------------------------------------------------------------
// watts_vision.c — Watts Vision thermostat
// ---------------------------------------------------------------------------
const WATTS_VISION_MARKER: u8 = 0xc6;
const WATTS_VISION_TYPE_SHORT: u8 = 0x14;
const WATTS_VISION_TYPE_LONG: u8 = 0x22;
const WATTS_VISION_TEMP_UNAVAILABLE: u16 = 0x084c;

fn watts_vision_setpoint_mode_str(mode: u8) -> &'static str {
    match mode {
        0x00 => "Comfort",
        0x01 => "Off",
        0x02 => "Anti-freeze",
        0x03 => "Reduced/ECO",
        0x04 => "Boost/Timer",
        0x08 => "Auto (Comfort phase)",
        0x0b => "Auto (Reduced phase)",
        0x10 => "Manual/Temporary",
        _ => "unknown",
    }
}

fn watts_vision_sensor_mode_str(sensor_flags: u8) -> &'static str {
    match sensor_flags & 0x3 {
        0 => "Amb",
        1 => "FLR",
        2 => "FLL",
        _ => "Air",
    }
}

pub fn watts_vision(bb: &BitBuffer) -> Vec<Decoded> {
    // 40-bit anchor: aa + repeated 0xd391 sync.
    const PREAMBLE: [u8; 5] = [0xaa, 0xd3, 0x91, 0xd3, 0x91];

    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let row_len = row.bits;

    let bitpos = row
        .find_pattern(&PREAMBLE, PREAMBLE.len() * 8)
        .unwrap_or(row_len);
    if bitpos >= row_len {
        return Vec::new();
    }
    let bitpos = bitpos + PREAMBLE.len() * 8;

    // Need at least the length byte (1) to know the body size.
    if bitpos + 8 > row_len {
        return Vec::new();
    }

    // Peek the length byte: total on-air bytes = LEN + 3.
    let length = get_byte(row, bitpos);
    if length != WATTS_VISION_TYPE_SHORT && length != WATTS_VISION_TYPE_LONG {
        return Vec::new();
    }

    let total_bits = (usize::from(length) + 3) * 8;
    if bitpos + total_bits > row_len {
        return Vec::new();
    }

    let b = get_bytes(row, bitpos, usize::from(length) + 3);

    let len = usize::from(length);

    // CRC_MDB: CRC-16/MODBUS over the LEN-2 data bytes, little-endian.
    let crc_mdb_calc = crc16le(0xa001, 0xffff, &b[1..1 + (len - 2)]);
    let crc_mdb = (u16::from(b[len]) << 8) | u16::from(b[len - 1]);
    if crc_mdb_calc != crc_mdb {
        return Vec::new();
    }

    // CRC_CMS: CRC-16/CMS over LEN + data, big-endian.
    let crc_cms_calc = crc16(0x8005, 0xffff, &b[..len + 1]);
    let crc_cms = (u16::from(b[len + 1]) << 8) | u16::from(b[len + 2]);
    if crc_cms_calc != crc_cms {
        return Vec::new();
    }

    if b[5] != WATTS_VISION_MARKER {
        return Vec::new();
    }

    let id = (u32::from(b[1]) << 24)
        | (u32::from(b[2]) << 16)
        | (u32::from(b[3]) << 8)
        | u32::from(b[4]);
    let dest = (u32::from(b[6]) << 24)
        | (u32::from(b[7]) << 16)
        | (u32::from(b[8]) << 8)
        | u32::from(b[9]);
    let id_str = format!("{id:08x}");
    let dest_str = format!("{dest:08x}");
    let msg_type = if length == WATTS_VISION_TYPE_SHORT {
        "command"
    } else {
        "status"
    };

    let mut d = make("Watts-Vision")
        .device(id_str.clone())
        .extra("dest", dest_str)
        .extra("msg_type", msg_type);

    // Walk the record stream generically: value length is encoded in the
    // tag's top two bits.
    let records_len = length as i32 - 11;
    let mut pos = 0i32;
    while pos < records_len {
        let tag = b[10 + pos as usize];
        if tag == 0x00 {
            break; // parser terminator
        }
        let value_len = i32::from(tag >> 6) + 1;
        if pos + 1 + value_len > records_len {
            break;
        }
        let val = &b[11 + pos as usize..11 + (pos + value_len) as usize];

        match tag {
            0x03 => d = d.extra("association_id", val[0].to_string()),
            0xdf => d = d.extra(
                "state_raw",
                format!("{:02x}{:02x}{:02x}{:02x}", val[0], val[1], val[2], val[3]),
            ),
            0x3b => d = d.extra("flags_raw", format!("{:02x}", val[0])),
            0x8d => {
                d = d
                    .extra("report_flags_0", format!("{:02x}", val[0]))
                    .extra("report_flags_1", format!("{:02x}", val[1]))
                    .extra("report_flags_2", format!("{:02x}", val[2]))
            }
            0x8a => {
                let setpoint_raw = (u16::from(val[0]) << 8) | u16::from(val[1]);
                if setpoint_raw != WATTS_VISION_TEMP_UNAVAILABLE {
                    d = d.extra(
                        "mode_setpoint_F",
                        format!("{:.1}", f64::from(setpoint_raw) / 10.0),
                    );
                }
                d = d.extra("setpoint_mode", watts_vision_setpoint_mode_str(val[2]));
            }
            0x4b => {
                let temperature_raw = (u16::from(val[0]) << 8) | u16::from(val[1]);
                if temperature_raw != WATTS_VISION_TEMP_UNAVAILABLE {
                    d = d.extra(
                        "temperature_F",
                        format!("{:.1}", f64::from(temperature_raw) / 10.0),
                    );
                }
            }
            0x5e => {
                let temperature_2_raw = (u16::from(val[0]) << 8) | u16::from(val[1]);
                if temperature_2_raw != WATTS_VISION_TEMP_UNAVAILABLE {
                    d = d.extra(
                        "temperature_2_F",
                        format!("{:.1}", f64::from(temperature_2_raw) / 10.0),
                    );
                }
            }
            0xcc => {
                let floor_limit_1_raw = (u16::from(val[0]) << 8) | u16::from(val[1]);
                let floor_limit_2_raw = (u16::from(val[2]) << 8) | u16::from(val[3]);
                if floor_limit_1_raw != 0 {
                    d = d.extra(
                        "floor_limit_1_F",
                        format!("{:.1}", f64::from(floor_limit_1_raw) / 10.0),
                    );
                }
                if floor_limit_2_raw != 0 {
                    d = d.extra(
                        "floor_limit_2_F",
                        format!("{:.1}", f64::from(floor_limit_2_raw) / 10.0),
                    );
                }
            }
            0x8e => {
                d = d
                    .extra("setpoint_min_C", val[0].to_string())
                    .extra("setpoint_max_C", val[1].to_string())
                    .extra("sensor_mode", watts_vision_sensor_mode_str(val[2]))
                    .extra("sensor_flags_raw", format!("{:02x}", val[2]))
            }
            0x4c => {
                d = d
                    .extra("diagnostic_code", format!("{:02x}", val[0]))
                    .extra("diagnostic_flags", format!("{:02x}", val[1]))
            }
            _ => {}
        }

        pos += 1 + value_len;
    }

    vec![d.extra("mic", "CRC").raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        // malibu_surfband.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(833.0, 15000.0, 17000.0),
            malibu_surfband,
        ),
        // marlec_solar.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(20.0, 0.0, 300.0), marlec_solar),
        // maverick_xr30.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(360.0, 0.0, 4096.0), maverick_xr30),
        // maverick_xr50.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(107.0, 0.0, 2200.0), maverick_xr50),
        // mcpower_kinetic.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(10.0, 0.0, 300.0), mcpower_kinetic),
        // mueller_hotrod.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(26.0, 0.0, 2500.0), mueller_hotrod),
        // oregon_scientific_wmr500.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(26.0, 0.0, 312.0),
            oregon_scientific_wmr500,
        ),
        // rfm69_lowpowerlab_moteino.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(18.0, 0.0, 400.0),
            rfm69_lowpowerlab_moteino,
        ),
        // silver_spring_mesh.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(10.0, 0.0, 1000.0),
            silver_spring_mesh,
        ),
        // simplisafe_gen3.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(208.0, 0.0, 7000.0), simplisafe_gen3),
        // thermopro_tp28b.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(105.0, 0.0, 5500.0), thermopro_tp28b),
        // thermopro_tp82xb.c (TP828B)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(102.0, 0.0, 1500.0),
            thermopro_tp828b,
        ),
        // thermopro_tp82xb.c (TP829B)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(102.0, 0.0, 1500.0),
            thermopro_tp829b,
        ),
        // thermopro_tp86xb.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(104.0, 0.0, 2000.0), thermopro_tp86xb),
        // thermopro_tx7b.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(108.0, 0.0, 1500.0), thermopro_tx7b),
        // typhur_sync_gold.c
        Protocol::fsk_pulse(
            RTL433,
            OokSpec::pcm(13.0, 0.0, 3000.0),
            typhur_sync_gold,
        ),
        // watts_vision.c
        Protocol::fsk_pulse(RTL433, OokSpec::pcm(26.0, 0.0, 1000.0), watts_vision),
    ]
}
