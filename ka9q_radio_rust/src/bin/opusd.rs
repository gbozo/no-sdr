//! `opusd` — transcode a PCM RTP stream to Opus RTP.

use std::net::SocketAddr;
use std::process::exit;
use std::time::Duration;

use ka9q_radio::audio::{LinearResampler, OpusEncoder};
use ka9q_radio::multicast::UdpSender;
use ka9q_radio::netaudio::AudioStream;
use ka9q_radio::rtp::{RtpSender, OPUS_PT};

fn main() {
    let mut input = None;
    let mut output = None;
    let mut iface = None;
    let mut rate = 24_000u32;
    let mut channels = 1u8;
    let mut bitrate = 0i32;
    let mut ssrc = 0x4f50_5553;
    let mut ttl = 0u8;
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
                println!(
                    "usage: opusd --pcm-in GROUP --opus-out GROUP [--iface IF] [--rate HZ] \
                     [--channels N] [--bitrate BPS] [--ssrc HEX] [--ttl N]"
                );
                exit(0);
            }
            "-I" | "--pcm-in" => input = Some(need()),
            "-R" | "--opus-out" | "--opus-out" => output = Some(need()),
            "--iface" => iface = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--channels" => channels = need().parse().unwrap_or(channels),
            "--bitrate" => bitrate = need().parse().unwrap_or(0),
            "--ssrc" => {
                let v = need();
                ssrc = u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or(ssrc);
            }
            "--ttl" => ttl = need().parse().unwrap_or(0),
            _ => {}
        }
    }
    let (Some(input), Some(output)) = (input, output) else {
        eprintln!("opusd: must specify --pcm-in and --opus-out");
        exit(2);
    };
    let in_dest: SocketAddr = ka9q_radio::multicast::parse_dest(&input, 5004).unwrap_or_else(|e| {
        eprintln!("opusd: {e}");
        exit(1)
    });
    let out_dest: SocketAddr =
        ka9q_radio::multicast::parse_dest(&output, 5004).unwrap_or_else(|e| {
            eprintln!("opusd: {e}");
            exit(1)
        });
    let mut stream =
        AudioStream::join(in_dest, iface.as_deref(), rate, channels).unwrap_or_else(|e| {
            eprintln!("opusd: {e}");
            exit(1)
        });
    let mut sender = UdpSender::new(out_dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("opusd: {e}");
        exit(1)
    });
    let mut enc = OpusEncoder::new(
        48_000,
        2,
        opus::Application::Audio,
        bitrate,
        opus::Bandwidth::Fullband,
        opus::Signal::Auto,
        false,
        false,
    )
    .unwrap_or_else(|e| {
        eprintln!("opusd: {e}");
        exit(1)
    });
    let mut resampler = LinearResampler::new(rate, 48_000, channels as usize, 2);
    let mut rtp = RtpSender::new(ssrc, OPUS_PT);
    let mut packet = Vec::new();
    let mut payload = Vec::new();
    let mut count = 0u64;
    loop {
        match stream.recv_timeout(Duration::from_secs(2)) {
            Ok(Some(pkt)) => {
                if pkt.rate != rate || pkt.channels != channels {
                    rate = pkt.rate;
                    channels = pkt.channels;
                    resampler = LinearResampler::new(rate, 48_000, channels as usize, 2);
                }
                let pcm = resampler.process(&pkt.samples);
                if pcm.is_empty() {
                    continue;
                }
                if enc.encode(&pcm, &mut payload).is_err() {
                    continue;
                }
                let frames = pcm.len() / 2;
                rtp.packet(&payload, frames as u32, false, &mut packet);
                if sender.send(&packet).is_err() {
                    break;
                }
                count += 1;
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("opusd: {e}");
                break;
            }
        }
    }
    eprintln!("opusd: {count} packets");
}
