//! `packetd` — decode 1200 baud AFSK AX.25 from PCM RTP and re-multicast the
//! frames as RTP AX.25.
//!
//! Each input RTP SSRC keeps its own output SSRC, sequence number and
//! timestamp, as `packetd.c` does.  The input sample rate is taken from the
//! first packet (the stream learns it from radiod status beacons), not a
//! single process-wide constant.  RTP timestamp gaps are padded with silence
//! (capped like the C tool) before the AFSK demodulator.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::process::exit;
use std::time::Duration;

use ka9q_radio::afsk::AfskBank;
use ka9q_radio::audio::stereo_to_mono;
use ka9q_radio::ax25::Ax25Frame;
use ka9q_radio::multicast::{parse_dest, UdpSender};
use ka9q_radio::netaudio::{gap_silence, AudioStream};
use ka9q_radio::rtp::{RtpSender, AX25_PT};

/// C packetd pads at most this many samples across a gap.
const MAX_GAP_PAD: u32 = 1920;

fn usage() {
    eprintln!(
        "packetd {}\n\
         usage: packetd [options] -I PCM_GROUP... [-R AX25_GROUP]\n\
           -I, --pcm-in GROUP    input PCM multicast group (repeatable)\n\
           -R, --ax25-out GROUP  output AX.25 RTP group\n\
           --rate HZ             fallback input sample rate (default 24000)\n\
           --iface IFACE         network interface\n\
           --ttl N               output TTL\n\
           -v, --verbose         print decoded frames\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut inputs = Vec::new();
    let mut output = None;
    let mut rate = 24_000u32;
    let mut iface = None;
    let mut ttl = 0u8;
    let mut verbose = false;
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
                println!("packetd {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-I" | "--pcm-in" => inputs.push(need()),
            "-R" | "--ax25-out" => output = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--iface" => iface = Some(need()),
            "--ttl" | "-T" => ttl = need().parse().unwrap_or(0),
            "-v" | "--verbose" => verbose = true,
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => inputs.push(a),
        }
    }
    let Some(output) = output else {
        eprintln!("packetd: --ax25-out is required");
        exit(2);
    };
    if inputs.is_empty() {
        eprintln!("packetd: at least one --pcm-in is required");
        exit(2);
    }
    let out_dest: SocketAddr = parse_dest(&output, 5004).unwrap_or_else(|e| {
        eprintln!("packetd: {e}");
        exit(1)
    });
    let mut streams: Vec<(AudioStream, Option<AfskBank>)> = inputs
        .iter()
        .map(|g| {
            let dest = parse_dest(g, 5004).unwrap_or_else(|e| {
                eprintln!("packetd: {e}");
                exit(1)
            });
            let stream = AudioStream::join(dest, iface.as_deref(), rate, 1).unwrap_or_else(|e| {
                eprintln!("packetd: {e}");
                exit(1)
            });
            // Defer AfskBank creation until the first packet so a status
            // beacon can supply the real sample rate.
            (stream, None)
        })
        .collect();
    let sender = UdpSender::new(out_dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("packetd: {e}");
        exit(1)
    });
    // One output RTP stream per input SSRC, matching C packetd's sessions.
    let mut senders: HashMap<u32, RtpSender> = HashMap::new();
    let mut packet = Vec::new();
    loop {
        for (stream, bank) in &mut streams {
            match stream.recv_timeout(Duration::from_millis(200)) {
                Ok(Some(pkt)) => {
                    let mono = if pkt.channels == 2 {
                        stereo_to_mono(&pkt.samples)
                    } else {
                        pkt.samples.clone()
                    };
                    let bank = bank.get_or_insert_with(|| {
                        if verbose {
                            eprintln!(
                                "packetd: ssrc {:08x} {} Hz, {} channel(s)",
                                pkt.ssrc, pkt.rate, pkt.channels
                            );
                        }
                        AfskBank::new(pkt.rate.max(1000))
                    });
                    let mut frames = Vec::new();
                    // Pad short gaps so HDLC bit timing survives a lost RTP
                    // packet.  The C tool caps this at 1920 samples.
                    if pkt.gap_samples > 0 {
                        let silence = gap_silence(pkt.gap_samples, 1, MAX_GAP_PAD);
                        frames.extend(bank.push_samples(&silence));
                    }
                    frames.extend(bank.push_samples(&mono));
                    for frame in frames {
                        let Some(ax) = Ax25Frame::parse(&frame) else {
                            continue;
                        };
                        let out = senders
                            .entry(pkt.ssrc)
                            .or_insert_with(|| RtpSender::new(pkt.ssrc, AX25_PT));
                        // C advances the output timestamp by the frame length
                        // in bytes, not by audio samples.
                        out.packet(&frame, frame.len() as u32, false, &mut packet);
                        let _ = sender.send(&packet);
                        if verbose {
                            println!("{:08x} {}", pkt.ssrc, ax.tnc2());
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => eprintln!("packetd: {e}"),
            }
        }
    }
}
