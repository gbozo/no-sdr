//! `packetd` — decode 1200 baud AFSK AX.25 from PCM RTP and re-multicast the
//! frames as RTP AX.25.

use std::net::SocketAddr;
use std::process::exit;
use std::time::Duration;

use ka9q_radio::afsk::AfskBank;
use ka9q_radio::audio::stereo_to_mono;
use ka9q_radio::ax25::Ax25Frame;
use ka9q_radio::multicast::{parse_dest, UdpSender};
use ka9q_radio::netaudio::AudioStream;
use ka9q_radio::rtp::{RtpSender, AX25_PT};

fn usage() {
    eprintln!(
        "packetd {}\n\
         usage: packetd [options] -I PCM_GROUP... [-R AX25_GROUP]\n\
           -I, --pcm-in GROUP    input PCM multicast group (repeatable)\n\
           -R, --ax25-out GROUP  output AX.25 RTP group\n\
           --rate HZ             input sample rate hint (default 24000)\n\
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
    let mut streams: Vec<(AudioStream, AfskBank)> = inputs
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
            (stream, AfskBank::new(rate))
        })
        .collect();
    let mut sender = UdpSender::new(out_dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("packetd: {e}");
        exit(1)
    });
    let mut rtp = RtpSender::new(0x5041_434b, AX25_PT);
    let mut packet = Vec::new();
    let mut count = 0u64;
    loop {
        for (stream, bank) in &mut streams {
            match stream.recv_timeout(Duration::from_millis(200)) {
                Ok(Some(pkt)) => {
                    let mono = if pkt.channels == 2 {
                        stereo_to_mono(&pkt.samples)
                    } else {
                        pkt.samples.clone()
                    };
                    for frame in bank.push_samples(&mono) {
                        let Some(ax) = Ax25Frame::parse(&frame) else {
                            continue;
                        };
                        rtp.packet(&frame, 1, false, &mut packet);
                        let _ = sender.send(&packet);
                        count += 1;
                        if verbose {
                            println!("{}", ax.tnc2());
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => eprintln!("packetd: {e}"),
            }
        }
    }
    #[allow(unreachable_code)]
    {
        eprintln!("packetd: {count} frames");
    }
}
