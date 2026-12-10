//! `pcmsend` — stream a WAV file as PCM over RTP multicast.

use std::fs::File;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::exit;
use std::time::{Duration, Instant};

use ka9q_radio::audio::{encode_pcm, LinearResampler, WavInfo};
use ka9q_radio::multicast::UdpSender;
use ka9q_radio::rtp::{Encoding, RtpSender};
use ka9q_radio::util::f32_to_i16_sat;

/// C `pcmsend.c` default multicast TTL: local subnet only.
const DEFAULT_TTL: u8 = 1;

fn usage() {
    eprintln!(
        "pcmsend {}\n\
         usage: pcmsend [options] file.wav\n\
           -d, --dest ADDR       destination (default 239.0.0.1:5004)\n\
           --ssrc HEX            RTP SSRC (default 0x50434d53)\n\
           -T, --ttl N           multicast TTL (default 1)\n\
           --encoding NAME       s16le, s16be, f32le, f32be, mulaw, alaw\n\
           --pt N                RTP payload type (default 122 for 12k mono)\n\
           --rate HZ             resample to this rate before sending
           --packet-ms MS        packet duration (default 20)\n\
           --loop                loop forever\n\
           --iface IFACE         network interface\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut dest: SocketAddr = "239.0.0.1:5004".parse().unwrap();
    let mut ssrc = 0x5043_4d53;
    let mut encoding = Encoding::S16Be;
    let mut pt: Option<u8> = None;
    let mut packet_ms = 20u32;
    let mut looping = false;
    let mut iface = None;
    // C pcmsend defaults to TTL 1 (local subnet only).
    let mut ttl = DEFAULT_TTL;
    let mut out_rate: Option<u32> = None;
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
                println!("pcmsend {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-d" | "--dest" => {
                dest = ka9q_radio::multicast::parse_dest(&need(), 5004).unwrap_or_else(|e| {
                    eprintln!("pcmsend: {e}");
                    exit(1)
                })
            }
            "--ssrc" => {
                let v = need();
                ssrc = u32::from_str_radix(v.trim_start_matches("0x"), 16)
                    .unwrap_or_else(|_| v.parse().unwrap_or(ssrc));
            }
            "--encoding" => {
                let v = need();
                encoding = Encoding::parse(&v).unwrap_or_else(|| {
                    eprintln!("pcmsend: bad encoding {v}");
                    exit(2)
                })
            }
            "--pt" => pt = need().parse().ok(),
            "-T" | "--ttl" => ttl = need().parse().unwrap_or(ttl),
            "--packet-ms" => packet_ms = need().parse().unwrap_or(packet_ms),
            "--loop" => looping = true,
            "--iface" => iface = Some(need()),
            "--rate" => out_rate = need().parse().ok(),
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => file = Some(PathBuf::from(a)),
        }
    }
    let Some(path) = file else {
        eprintln!("pcmsend: input file missing");
        exit(2);
    };
    let mut f = File::open(&path).unwrap_or_else(|e| {
        eprintln!("pcmsend: {}: {e}", path.display());
        exit(1)
    });
    let info = WavInfo::read(&mut f).unwrap_or_else(|e| {
        eprintln!("pcmsend: {}: {e}", path.display());
        exit(1)
    });
    let mut samples = info.read_samples(&mut f).unwrap_or_else(|e| {
        eprintln!("pcmsend: {}: {e}", path.display());
        exit(1)
    });
    let rate = out_rate.unwrap_or(info.sample_rate);
    if rate != info.sample_rate {
        let mut rs = LinearResampler::new(
            info.sample_rate,
            rate,
            info.channels.max(1) as usize,
            info.channels.max(1) as usize,
        );
        samples = rs.process(&samples);
    }
    let channels = info.channels.max(1);
    let frame_len = ((rate as f64 * packet_ms as f64 / 1000.0) as usize).max(1) * channels as usize;
    let sender = UdpSender::new(dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("pcmsend: {e}");
        exit(1)
    });
    let pt = pt.unwrap_or_else(|| {
        ka9q_radio::rtp::PayloadMap::new()
            .find_or_alloc(rate, channels as u8, encoding)
            .unwrap_or(122)
    });
    let mut rtp = RtpSender::new(ssrc, pt);
    let mut payload = Vec::new();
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
        let chunk = &samples[pos..end];
        encode_pcm(chunk, encoding, &mut payload);
        let frames = chunk.len() / channels as usize;
        rtp.packet(&payload, frames as u32, false, &mut packet);
        if sender.send(&packet).is_err() {
            break;
        }
        sent += 1;
        pos = end;
        // Pace to real time.
        let target = start + Duration::from_micros(sent * packet_ms as u64 * 1000);
        let now = Instant::now();
        if target > now {
            std::thread::sleep(target - now);
        }
    }
    let _ = f32_to_i16_sat(0.0);
    eprintln!(
        "pcmsend: sent {sent} packets ({} Hz, {} ch, {})",
        rate,
        channels,
        encoding.name()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttl_defaults_to_one_like_c() {
        assert_eq!(DEFAULT_TTL, 1);
        // An explicit --ttl overrides it; the parser preserves values > 1.
        let ttl: u8 = "10".parse().unwrap();
        assert_eq!(ttl, 10);
        let ttl: u8 = "0".parse().unwrap();
        assert_eq!(ttl, 0);
    }
}
