//! Shared helpers for `pcmrecord`: output-format selection, `--exec`
//! substitutions, exact RTP payload accounting and period-aligned
//! segmentation.
//!
//! These live in the library (rather than the binary) so they can be unit
//! tested with `cargo test --lib`.  The behaviour follows `pcmrecord.c`:
//!
//! * Opus/Opus-VoIP streams are muxed into Ogg Opus by default; `--wav`
//!   forces the decoded-PCM WAV fallback and `--raw` selects headerless
//!   output.
//! * `--exec` expands `$$`, `$c`, `$d`, `$f`, `$h`, `$k`, `$m`, `$r`, `$s`
//!   in the command string before handing it to the shell.
//! * `--pad` aligns the first file to a `--length` boundary by inserting
//!   leading silence; `--reset` sizes later files so they end on a period
//!   boundary.

use crate::netaudio::AudioPacket;
use crate::rtp::Encoding;
use crate::status::ChannelStatus;
use crate::util::unix_time_ns;
use crate::{GPS_EPOCH_UNIX, GPS_UTC_OFFSET};

/// Concrete output container for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordFormat {
    /// Native WAV (always 16-bit PCM in the Rust port).
    Wav,
    /// Headerless bytes.
    ///
    /// For PCM encodings `--raw` writes the exact RTP payload (float, mu-law,
    /// A-law, S16BE/S16LE, ...), not normalized S16LE.  With `--wav --raw`
    /// an Opus stream is decoded and written as headerless S16LE.
    Raw,
    /// Ogg Opus, carrying the RTP payloads bit-for-bit.
    Ogg,
}

/// Pick the container for a stream encoding.
///
/// `ogg` is the explicit `--ogg` request, `wav` the explicit `--wav`
/// override.  Opus always prefers Ogg (as in the C tool, where `--raw` is
/// ignored for Opus); non-Opus streams stay WAV unless `--raw` is given.
pub fn choose_format(encoding: Encoding, raw: bool, ogg: bool, wav: bool) -> RecordFormat {
    let opus = matches!(encoding, Encoding::Opus | Encoding::OpusVoip);
    if opus && !wav {
        return RecordFormat::Ogg;
    }
    if raw {
        return RecordFormat::Raw;
    }
    let _ = ogg;
    RecordFormat::Wav
}

/// Bytes per sample in the RTP payload, matching `pcmrecord.c`'s `sampsize`.
/// Returns `None` for compressed encodings (Opus, AX.25) that have no PCM
/// frame size.
pub fn payload_sample_bytes(encoding: Encoding) -> Option<usize> {
    match encoding {
        Encoding::S16Le | Encoding::S16Be | Encoding::F16Le | Encoding::F16Be => Some(2),
        Encoding::F32Le | Encoding::F32Be => Some(4),
        Encoding::MuLaw | Encoding::ALaw => Some(1),
        _ => None,
    }
}

/// Payload bytes per interleaved frame (all channels).
pub fn payload_frame_bytes(encoding: Encoding, channels: u8) -> Option<usize> {
    payload_sample_bytes(encoding).map(|b| b * channels.max(1) as usize)
}

/// Number of whole frames in an RTP payload.
pub fn payload_frames(payload_len: usize, encoding: Encoding, channels: u8) -> u64 {
    match payload_frame_bytes(encoding, channels) {
        Some(frame) if frame > 0 => (payload_len / frame) as u64,
        _ => 0,
    }
}

/// C's `encoding_string()` names, used verbatim by `--exec`'s `$f`.
pub fn c_encoding_string(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::S16Le => "s16le",
        Encoding::S16Be => "s16be",
        Encoding::Opus => "opus",
        Encoding::OpusVoip => "opus-voip",
        Encoding::F32Le => "f32le",
        Encoding::F32Be => "f32be",
        Encoding::Ax25 => "ax.25",
        Encoding::F16Le => "f16le",
        Encoding::F16Be => "f16be",
        Encoding::MuLaw => "pcmu",
        Encoding::ALaw => "pcma",
        _ => "none",
    }
}

/// Values substituted into an `--exec` command.
#[derive(Debug, Clone)]
pub struct ExecVars {
    pub description: String,
    pub freq_hz: f64,
    pub channels: u8,
    pub rate: u32,
    pub ssrc: u32,
    pub encoding: Encoding,
}

impl ExecVars {
    /// Build the substitution set from an audio packet plus the most recent
    /// channel status (which supplies the tuned frequency, description and
    /// the receiver's output rate).
    pub fn from_packet(
        pkt: &AudioPacket,
        status: Option<&ChannelStatus>,
        description: &str,
    ) -> Self {
        let freq_hz = status.map(|s| s.tune_freq).unwrap_or(0.0);
        let rate = status
            .map(|s| s.output_samprate)
            .filter(|r| *r > 0)
            .map(|r| r as u32)
            .unwrap_or(pkt.rate);
        let channels = status
            .map(|s| s.output_channels)
            .filter(|c| (1..=2).contains(c))
            .map(|c| c as u8)
            .unwrap_or(pkt.channels.max(1));
        Self {
            description: sanitize_description(description),
            freq_hz,
            channels,
            rate: rate.max(1),
            ssrc: pkt.ssrc,
            encoding: pkt.encoding,
        }
    }
}

/// Replace characters that are awkward in a command line, matching
/// `sanitize_string()` in `pcmrecord.c`.
pub fn sanitize_description(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric()
                || matches!(c, ' ' | '_' | '-' | '.' | '@' | '+' | ',' | ':' | '/')
            {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Expand the C `pcmrecord --exec` substitutions.
///
/// `$$` yields a literal `$`; an unknown `$x` is dropped; a trailing `$` is
/// dropped.  This mirrors the `strsep()`-based loop in `pcmrecord.c`.
pub fn exec_substitute(command: &str, vars: &ExecVars) -> String {
    let mut out = String::with_capacity(command.len() + 16);
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let Some(code) = chars.next() else {
            break;
        };
        match code {
            '$' => out.push('$'),
            'd' => out.push_str(&vars.description),
            'h' => out.push_str(&format!("{:.1}", vars.freq_hz)),
            'k' => out.push_str(&format!("{:.4}", vars.freq_hz / 1000.0)),
            'm' => out.push_str(&format!("{:.7}", vars.freq_hz / 1_000_000.0)),
            'c' => out.push_str(&vars.channels.to_string()),
            'r' => out.push_str(&vars.rate.to_string()),
            's' => out.push_str(&vars.ssrc.to_string()),
            'f' => out.push_str(c_encoding_string(vars.encoding)),
            _ => {}
        }
    }
    out
}

/// Result of aligning a segment to a `--length` period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentPlan {
    /// Timestamp used for the file name and the WAV `auxi` start time.
    pub file_time_ns: i64,
    /// Leading silence frames (`--pad` on the first file).
    pub pad_frames: u64,
    /// Sample budget for this segment, or `None` for an unlimited file.
    pub limit_frames: Option<u64>,
}

/// Compute period alignment exactly as `session_file_init()` does.
///
/// `first` is true for the first file of a session.  With `pad` the first
/// file is back-dated to the period boundary and padded.  With `reset`
/// subsequent files get a `--length` budget adjusted by how far the current
/// packet is from the boundary (going to the next period when more than
/// halfway through).  Without either flag the file is unlimited and the
/// caller falls back to plain frame-count segmentation.
pub fn segment_plan(
    timestamp_ns: i64,
    length_secs: f64,
    rate: u32,
    pad: bool,
    reset: bool,
    first: bool,
) -> SegmentPlan {
    let mut plan = SegmentPlan {
        file_time_ns: timestamp_ns,
        pad_frames: 0,
        limit_frames: None,
    };
    if !(length_secs > 0.0) || rate == 0 {
        return plan;
    }
    let period_ns = (length_secs * 1e9).round() as i64;
    if period_ns <= 0 {
        return plan;
    }
    let period_start = timestamp_ns.div_euclid(period_ns) * period_ns;
    let mut skip_ns = timestamp_ns - period_start;
    let length_frames = (length_secs * rate as f64).round() as i64;

    if pad && first {
        let offset = (rate as f64 * skip_ns as f64 * 1e-9).round() as i64;
        plan.file_time_ns = period_start;
        plan.pad_frames = offset.max(0) as u64;
        plan.limit_frames = Some((length_frames - offset).max(0) as u64);
    } else if reset {
        if skip_ns > period_ns / 2 {
            skip_ns -= period_ns;
        }
        let offset = (rate as f64 * skip_ns as f64 * 1e-9).round() as i64;
        plan.limit_frames = Some((length_frames - offset).max(0) as u64);
    }
    plan
}

/// Convert an RTP packet timestamp to Unix nanoseconds using the channel
/// status clock (`clocktime` is nanoseconds since the GPS epoch).
///
/// Falls back to the wall clock when no status is available.
pub fn sender_time_ns(pkt: &AudioPacket, status: Option<&ChannelStatus>) -> i64 {
    if let Some(st) = status {
        if st.clocktime != 0 {
            // GPS epoch on the Unix time scale minus the current GPS/UTC
            // offset, matching `UNIX_EPOCH - GPS_UTC_OFFSET` in timing.h.
            let base = (GPS_EPOCH_UNIX - GPS_UTC_OFFSET as i64) * 1_000_000_000;
            let rate = pkt.rate.max(1) as i64;
            let delta = pkt.timestamp.wrapping_sub(st.rtp_timesnap) as i32 as i64;
            let offset = (delta * 1_000_000_000) / rate;
            return st.clocktime.saturating_add(base).saturating_add(offset);
        }
    }
    unix_time_ns() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_defaults_to_ogg_with_wav_override() {
        assert_eq!(
            choose_format(Encoding::Opus, false, false, false),
            RecordFormat::Ogg
        );
        assert_eq!(
            choose_format(Encoding::OpusVoip, true, false, false),
            RecordFormat::Ogg,
            "--raw is ignored for Opus"
        );
        assert_eq!(
            choose_format(Encoding::Opus, false, false, true),
            RecordFormat::Wav
        );
        assert_eq!(
            choose_format(Encoding::Opus, true, false, true),
            RecordFormat::Raw
        );
        assert_eq!(
            choose_format(Encoding::S16Be, false, false, false),
            RecordFormat::Wav
        );
        assert_eq!(
            choose_format(Encoding::S16Le, true, false, false),
            RecordFormat::Raw
        );
        // --ogg is a no-op for non-Opus streams (WAV/auxi stays).
        assert_eq!(
            choose_format(Encoding::F32Le, false, true, false),
            RecordFormat::Wav
        );
    }

    #[test]
    fn payload_sizes_match_c_sampsize() {
        assert_eq!(payload_frame_bytes(Encoding::S16Le, 2), Some(4));
        assert_eq!(payload_frame_bytes(Encoding::S16Be, 1), Some(2));
        assert_eq!(payload_frame_bytes(Encoding::F32Le, 2), Some(8));
        assert_eq!(payload_frame_bytes(Encoding::MuLaw, 1), Some(1));
        assert_eq!(payload_frame_bytes(Encoding::ALaw, 2), Some(2));
        assert_eq!(payload_frame_bytes(Encoding::Opus, 2), None);
        assert_eq!(payload_frames(8, Encoding::F32Le, 2), 1);
        assert_eq!(payload_frames(7, Encoding::S16Le, 2), 1);
        assert_eq!(payload_frames(8, Encoding::Opus, 1), 0);
    }

    #[test]
    fn c_encoding_names_for_exec_substitution() {
        assert_eq!(c_encoding_string(Encoding::MuLaw), "pcmu");
        assert_eq!(c_encoding_string(Encoding::ALaw), "pcma");
        assert_eq!(c_encoding_string(Encoding::Ax25), "ax.25");
        assert_eq!(c_encoding_string(Encoding::OpusVoip), "opus-voip");
        assert_eq!(c_encoding_string(Encoding::S16Be), "s16be");
        assert_eq!(c_encoding_string(Encoding::NoEncoding), "none");
    }

    #[test]
    fn exec_expands_all_substitutions() {
        let vars = ExecVars {
            description: "20m dipole".into(),
            freq_hz: 14_074_000.0,
            channels: 2,
            rate: 24_000,
            ssrc: 0x1234_5678,
            encoding: Encoding::MuLaw,
        };
        assert_eq!(
            exec_substitute("rec -d $d -h $h -k $k -m $m -c $c -r $r -s $s -f $f", &vars),
            "rec -d 20m dipole -h 14074000.0 -k 14074.0000 -m 14.0740000 -c 2 -r 24000 \
             -s 305419896 -f pcmu"
        );
    }

    #[test]
    fn exec_dollar_escapes_and_unknown_codes() {
        let vars = ExecVars {
            description: String::new(),
            freq_hz: 0.0,
            channels: 1,
            rate: 48_000,
            ssrc: 1,
            encoding: Encoding::S16Le,
        };
        assert_eq!(exec_substitute("echo $$HOME", &vars), "echo $HOME");
        assert_eq!(exec_substitute("a$x b$", &vars), "a b");
    }

    #[test]
    fn description_is_sanitized_like_c() {
        assert_eq!(sanitize_description("A/B (test)+x,y"), "A/B _test_+x,y");
        assert_eq!(sanitize_description("µhf"), "_hf");
    }

    #[test]
    fn pad_aligns_first_segment_to_period() {
        // 3.3 s into a 15 s period.
        let ts = 3_300_000_000i64;
        let plan = segment_plan(ts, 15.0, 24_000, true, true, true);
        assert_eq!(plan.file_time_ns, 0);
        assert_eq!(plan.pad_frames, 79_200); // 3.3 s * 24000
        assert_eq!(plan.limit_frames, Some(360_000 - 79_200));
    }

    #[test]
    fn reset_snaps_later_segment_end_to_boundary() {
        // 14.8 s into a 15 s period: more than halfway, so use the next
        // boundary, giving a slightly longer file.
        let ts = 14_800_000_000i64;
        let plan = segment_plan(ts, 15.0, 24_000, false, true, false);
        assert_eq!(plan.file_time_ns, ts);
        assert_eq!(plan.pad_frames, 0);
        assert_eq!(plan.limit_frames, Some(360_000 + 4_800));

        // 1 s into the period, a later file is shortened by 1 s.
        let plan = segment_plan(16_000_000_000i64, 15.0, 24_000, false, true, false);
        assert_eq!(plan.limit_frames, Some(360_000 - 24_000));
    }

    #[test]
    fn plain_length_has_no_alignment_budget() {
        let plan = segment_plan(5_000_000_000, 15.0, 24_000, false, false, true);
        assert_eq!(plan.limit_frames, None);
        assert_eq!(plan.pad_frames, 0);
        assert_eq!(plan.file_time_ns, 5_000_000_000);
        // Pad only applies to the first file in C; later files stay open so
        // the caller keeps frame-count segmentation.
        let plan = segment_plan(20_000_000_000, 15.0, 24_000, true, false, false);
        assert_eq!(plan.limit_frames, None);
        assert_eq!(plan.pad_frames, 0);
    }

    #[test]
    fn sender_time_uses_status_clock_and_rtp_snap() {
        let pkt = AudioPacket {
            source: "127.0.0.1:5004".parse().unwrap(),
            ssrc: 1,
            payload_type: 111,
            sequence: 1,
            timestamp: 1_480,
            marker: false,
            rate: 24_000,
            channels: 1,
            encoding: Encoding::S16Le,
            samples: Vec::new(),
            payload_len: 0,
            payload: Vec::new(),
            gap_samples: 0,
        };
        let mut st = ChannelStatus::default();
        st.clocktime = 5_000_000_000_000;
        st.rtp_timesnap = 1_000;
        let base = (GPS_EPOCH_UNIX - GPS_UTC_OFFSET as i64) * 1_000_000_000;
        // 480 samples at 24 kHz = 20 ms.
        assert_eq!(
            sender_time_ns(&pkt, Some(&st)),
            st.clocktime + base + 20_000_000
        );
    }

    #[test]
    fn zero_length_disables_plan() {
        let plan = segment_plan(1, 0.0, 24_000, true, true, true);
        assert_eq!(
            plan,
            SegmentPlan {
                file_time_ns: 1,
                pad_frames: 0,
                limit_frames: None
            }
        );
    }
}
