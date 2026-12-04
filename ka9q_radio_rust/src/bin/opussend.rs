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
           --bitrate BPS       Opus bitrate (0 = auto)\n\
           --packet-ms MS      packet duration (2.5/5/10/20/40/60)\n\
           --loop              loop forever\n\
           --iface IFACE       network interface\n",
        ka9q_radio::VERSION
    );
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
    let mut bitrate = 0i32;
    let mut packet_ms = 20u32;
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
            "--bitrate" => bitrate = need().parse().unwrap_or(0),
            "--packet-ms" => packet_ms = need().parse().unwrap_or(20),
            "--loop" => looping = true,
            "--iface" => iface = Some(need()),
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => file = Some(PathBuf::from(a)),
        }
    }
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
    let frame_len = ((out_rate as f64 * packet_ms as f64 / 1000.0) as usize).max(1) * channels;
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
    let mut sender = UdpSender::new(dest, 0, true, iface.as_deref()).unwrap_or_else(|e| {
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
        let target = start + Duration::from_micros(sent * packet_ms as u64 * 1000);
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
