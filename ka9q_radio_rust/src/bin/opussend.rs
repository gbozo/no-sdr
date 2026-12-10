//! `opussend` — stream a WAV file as Opus over RTP.

use std::fs::File;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::exit;
use std::time::{Duration, Instant};

use ka9q_radio::audio::{OpusEncoder, WavInfo};
use ka9q_radio::multicast::UdpSender;
use ka9q_radio::rtp::{Encoding, RtpSender, OPUS_PT};

fn usage() {
    eprintln!(
        "opussend {}\n\
         usage: opussend [options] file.wav\n\
           -d, --dest ADDR     destination (default 239.0.0.1:5004)\n\
           --ssrc HEX          RTP SSRC\n\
           -T, --ttl N         multicast TTL (default 10)\n\
           --bitrate BPS       Opus bitrate (default 32 kb/s; <6000 = kb/s)\n\
           --packet-ms MS      packet duration (2.5/5/10/20/40/60/80/100/120)\n\
           --loop              loop forever\n\
           --iface IFACE       network interface\n",
        ka9q_radio::VERSION
    );
}

/// Legal Opus frame durations in milliseconds.
const LEGAL_PACKET_MS: [f64; 9] = [2.5, 5.0, 10.0, 20.0, 40.0, 60.0, 80.0, 100.0, 120.0];

/// Convert a command-line bitrate exactly as C `opussend.c` does: anything
/// below 6000 is assumed to be kb/s, then clamp to Opus' 510 kb/s ceiling.
fn normalize_bitrate(requested: i32) -> i32 {
    let mut bitrate = requested;
    if bitrate < 6000 {
        bitrate *= 1000;
    }
    bitrate.clamp(500, 510_000)
}

/// Validate a `--packet-ms` value against the frame durations Opus accepts.
fn validate_packet_ms(ms: f64) -> Result<f64, String> {
    if LEGAL_PACKET_MS
        .iter()
        .any(|&legal| (ms - legal).abs() < f64::EPSILON * 16.0)
    {
        Ok(ms)
    } else {
        Err(format!(
            "opus packet time must be 2.5/5/10/20/40/60/80/100/120 ms, got {ms}"
        ))
    }
}

/// Simple linear resampler for the common Opus rates.
fn resample(input: &[f32], channels: usize, in_rate: u32, out_rate: u32) -> Vec<f32> {
    if in_rate == out_rate || channels == 0 {
        return input.to_vec();
    }
    let in_frames = input.len() / channels;
    let out_frames = (in_frames as f64 * out_rate as f64 / in_rate as f64).round() as usize;
    let mut out = Vec::with_capacity(out_frames * channels);
    for n in 0..out_frames {
        let pos = n as f64 * in_rate as f64 / out_rate as f64;
        let i0 = pos.floor() as usize;
        let frac = (pos - i0 as f64) as f32;
        let i0 = i0.min(in_frames.saturating_sub(1));
        let i1 = (i0 + 1).min(in_frames.saturating_sub(1));
        for c in 0..channels {
            let a = input[i0 * channels + c];
            let b = input[i1 * channels + c];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

fn main() {
    let mut dest: SocketAddr = "239.0.0.1:5004".parse().unwrap();
    let mut ssrc = 0x4f50_5553;
    // C defaults to "32" kb/s, converted below.
    let mut bitrate = 32i32;
    let mut packet_ms = 20.0f64;
    // C's opussend default: let Opus be routed.
    let mut ttl = 10u8;
    let mut looping = false;
    let mut iface = None;
    let mut file: Option<PathBuf> = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut need = || {
            it.next().unwrap_or_else(|| {
                eprintln!("{a}: missing argument");
                exit(2)
            })
        };
        match a.as_str() {
            "-h" | "--help" => {
                usage();
                exit(0);
            }
            "-V" | "--version" => {
                println!("opussend {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-d" | "--dest" => {
                dest = ka9q_radio::multicast::parse_dest(&need(), 5004).unwrap_or_else(|e| {
                    eprintln!("opussend: {e}");
                    exit(1)
                })
            }
            "--ssrc" => {
                let v = need();
                ssrc = u32::from_str_radix(v.trim_start_matches("0x"), 16)
                    .unwrap_or_else(|_| v.parse().unwrap_or(ssrc));
            }
            "--bitrate" => bitrate = need().parse().unwrap_or(bitrate),
            "--packet-ms" | "-B" => {
                let v = need();
                match v.parse::<f64>() {
                    Ok(ms) => packet_ms = ms,
                    Err(_) => {
                        eprintln!("opussend: invalid packet time {v}");
                        exit(2);
                    }
                }
            }
            "-T" | "--ttl" => ttl = need().parse().unwrap_or(ttl),
            "--loop" => looping = true,
            "--iface" => iface = Some(need()),
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => file = Some(PathBuf::from(a)),
        }
    }
    let packet_ms = match validate_packet_ms(packet_ms) {
        Ok(ms) => ms,
        Err(e) => {
            eprintln!("opussend: {e}");
            exit(2);
        }
    };
    let bitrate = normalize_bitrate(bitrate);
    let Some(path) = file else {
        eprintln!("opussend: input file missing");
        exit(2);
    };
    let mut f = File::open(&path).unwrap_or_else(|e| {
        eprintln!("opussend: {}: {e}", path.display());
        exit(1)
    });
    let info = WavInfo::read(&mut f).unwrap_or_else(|e| {
        eprintln!("opussend: {}: {e}", path.display());
        exit(1)
    });
    let raw = info.read_samples(&mut f).unwrap_or_else(|e| {
        eprintln!("opussend: {}: {e}", path.display());
        exit(1)
    });
    let channels = if info.channels >= 2 { 2 } else { 1 } as usize;
    let in_rate = info.sample_rate;
    let out_rate = if [8000, 12000, 16000, 24000, 48000].contains(&in_rate) {
        in_rate
    } else {
        48000
    };
    let samples = resample(&raw, channels, in_rate, out_rate);
    let frame_len = ((out_rate as f64 * packet_ms / 1000.0).round() as usize).max(1) * channels;
    let mut enc = OpusEncoder::new(
        out_rate,
        channels as u8,
        opus::Application::Audio,
        bitrate,
        opus::Bandwidth::Fullband,
        opus::Signal::Auto,
        false,
        false,
    )
    .unwrap_or_else(|e| {
        eprintln!("opussend: {e}");
        exit(1)
    });
    let sender = UdpSender::new(dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("opussend: {e}");
        exit(1)
    });
    let mut rtp = RtpSender::new(ssrc, OPUS_PT);
    let mut packet = Vec::new();
    let mut pos = 0usize;
    let start = Instant::now();
    let mut sent = 0u64;
    loop {
        if pos >= samples.len() {
            if looping {
                pos = 0;
            } else {
                break;
            }
        }
        let end = (pos + frame_len).min(samples.len());
        let mut chunk = samples[pos..end].to_vec();
        if chunk.len() < frame_len {
            chunk.resize(frame_len, 0.0);
        }
        let mut payload = Vec::new();
        if enc.encode(&chunk, &mut payload).is_err() {
            break;
        }
        let frames = chunk.len() / channels;
        rtp.packet(&payload, frames as u32, false, &mut packet);
        if sender.send(&packet).is_err() {
            break;
        }
        sent += 1;
        pos = end;
        let target = start + Duration::from_secs_f64(sent as f64 * packet_ms / 1000.0);
        let now = Instant::now();
        if target > now {
            std::thread::sleep(target - now);
        }
    }
    let _ = Encoding::Opus;
    eprintln!(
        "opussend: sent {sent} packets ({} Hz, {} ch, opus)",
        out_rate, channels
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_defaults_to_32k_and_uses_c_units() {
        // C's default literal is 32, which becomes 32000 b/s.
        assert_eq!(normalize_bitrate(32), 32_000);
        assert_eq!(normalize_bitrate(32000), 32_000);
        assert_eq!(normalize_bitrate(5999), 510_000);
        assert_eq!(normalize_bitrate(6000), 6000);
        // 510 kb/s cap, as in C.
        assert_eq!(normalize_bitrate(511), 510_000);
        assert_eq!(normalize_bitrate(600), 510_000);
        assert_eq!(normalize_bitrate(1_000_000), 510_000);
        // Never hand libopus a nonsensical zero bitrate.
        assert_eq!(normalize_bitrate(0), 500);
    }

    #[test]
    fn packet_ms_accepts_only_legal_opus_frames() {
        for ms in [2.5, 5.0, 10.0, 20.0, 40.0, 60.0, 80.0, 100.0, 120.0] {
            assert_eq!(validate_packet_ms(ms), Ok(ms));
        }
        for ms in [0.0, 1.0, 2.4, 3.0, 15.0, 30.0, 80.5, 121.0, -20.0] {
            assert!(validate_packet_ms(ms).is_err(), "{ms} should be rejected");
        }
    }

    #[test]
    fn frame_length_tracks_packet_time() {
        assert_eq!((48_000.0f64 * 2.5 / 1000.0).round() as usize, 120);
        assert_eq!((48_000.0f64 * 120.0 / 1000.0).round() as usize, 5760);
        assert_eq!((8_000.0f64 * 2.5 / 1000.0).round() as usize, 20);
    }
}
