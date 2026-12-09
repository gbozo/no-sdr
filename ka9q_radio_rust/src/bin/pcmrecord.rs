//! `pcmrecord` — record an RTP PCM/Opus stream to WAV, raw stdout, or a
//! child process.
//!
//! Opus streams are decoded to PCM and stored as 16-bit WAV (not Ogg Opus);
//! this keeps the tool dependency-light and matches the raw-PCM consumers.
//! RTP timestamp gaps are filled with silence, and the WAV header is written
//! from the first packet's actual rate/channel count.  A SDR Console `auxi`
//! chunk carries the center frequency (from status or `--center`) and
//! recording start/stop times.

use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{exit, Command, Stdio};

use ka9q_radio::audio::WavWriter;
use ka9q_radio::config::Dictionary;
use ka9q_radio::netaudio::{gap_silence, AudioStream};
use ka9q_radio::util::f32_to_i16_sat;

fn usage() {
    eprintln!(
        "pcmrecord {}\n\
         usage: pcmrecord [options] [config.conf]\n\
           -d, --data GROUP      audio multicast group\n\
           -c, --channel NAME    config section providing data=\n\
           -s, --status NAME     status group for channel metadata\n\
           --iface IFACE         network interface\n\
           --rate HZ             fallback sample rate (default 24000)\n\
           --channels N          fallback channels (default 1)\n\
           --center HZ           override auxi center frequency (from status by default)\n\
           -o, --output FILE     WAV file (default pcm-<time>.wav)\n\
           --stdout, --catmode  raw S16LE to stdout\n\
           -e, --exec CMD        pipe raw S16LE to a command\n\
           --duration SEC        stop after SEC\n\
           --count N             stop after N packets\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut data = None;
    let mut section = None;
    let mut iface = None;
    let mut rate = 24_000u32;
    let mut channels = 1u8;
    let mut output = None;
    let mut to_stdout = false;
    let mut exec = None;
    let mut duration = None;
    let mut max_packets = None;
    let mut config = None;
    let mut center_override: Option<i64> = None;
    let mut status_group: Option<String> = None;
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
                println!("pcmrecord {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-d" | "--data" => data = Some(need()),
            "-c" | "--channel" => section = Some(need()),
            "-s" | "--status" => status_group = Some(need()),
            "--iface" => iface = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--channels" => channels = need().parse().unwrap_or(channels),
            "--center" => {
                let v = need();
                let hz = ka9q_radio::config::parse_number(&v)
                    .or_else(|| v.parse::<f64>().ok())
                    .unwrap_or(0.0);
                center_override = Some(hz.round() as i64);
            }
            "-o" | "--output" => output = Some(PathBuf::from(need())),
            "--stdout" | "--catmode" => to_stdout = true,
            "-e" | "--exec" => exec = Some(need()),
            "--duration" => duration = Some(need().parse::<f64>().unwrap_or(0.0)),
            "--count" => max_packets = need().parse().ok(),
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                usage();
                exit(2);
            }
            _ => config = Some(PathBuf::from(a)),
        }
    }
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if data.is_none() {
                let sec = section.clone().unwrap_or_else(|| "default".into());
                data = d
                    .get(&sec, "data")
                    .map(str::to_string)
                    .or_else(|| d.get("global", "data").map(str::to_string));
            }
            if status_group.is_none() {
                status_group = Some(d.get_string("global", "status", "radiod.local").to_string());
            }
        }
    }
    let Some(spec) = data else {
        eprintln!("pcmrecord: no data group");
        exit(2);
    };
    let dest: SocketAddr =
        match ka9q_radio::multicast::parse_dest(&spec, ka9q_radio::DEFAULT_RTP_PORT) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("pcmrecord: {e}");
                exit(1);
            }
        };
    let status_dest =
        status_group.as_deref().and_then(|s| {
            match ka9q_radio::multicast::parse_dest(s, ka9q_radio::DEFAULT_STAT_PORT) {
                Ok(d) => Some(d),
                Err(e) => {
                    eprintln!("pcmrecord: status group {s}: {e}");
                    None
                }
            }
        });
    let mut stream =
        match AudioStream::join_with_status(dest, status_dest, iface.as_deref(), rate, channels) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("pcmrecord: {e}");
                exit(1);
            }
        };
    // Defer opening the WAV file until the first packet so the header uses
    // the stream's real sample rate and channel count instead of the CLI
    // fallback values (the C tool also derives these from status beacons).
    let wav_path = if to_stdout || exec.is_some() {
        None
    } else {
        Some(output.unwrap_or_else(|| {
            PathBuf::from(format!(
                "pcm-{}.wav",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            ))
        }))
    };
    let mut wav: Option<WavWriter> = None;
    let mut last_center = 0i64;
    let mut child = exec.as_ref().map(|cmd| {
        let mut parts = cmd.split_whitespace();
        let prog = parts.next().unwrap_or("aplay");
        Command::new(prog)
            .args(parts)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| {
                eprintln!("pcmrecord: {cmd}: {e}");
                exit(1)
            })
    });
    let start = std::time::Instant::now();
    let mut packets = 0u64;
    loop {
        if let Some(d) = duration {
            if d > 0.0 && start.elapsed().as_secs_f64() >= d {
                break;
            }
        }
        match stream.recv() {
            Ok(Some(pkt)) => {
                packets += 1;
                // Center frequency for the auxi chunk: explicit override,
                // else the latest status beacon for this data SSRC.
                let center_hz = center_override.unwrap_or_else(|| {
                    stream
                        .status_channels
                        .get(&pkt.ssrc)
                        .map(|c| c.tune_freq.round() as i64)
                        .unwrap_or(0)
                });
                // Status may arrive after the first audio packet; patch the
                // auxi center frequency in the already-open WAV file.
                if center_hz > 0 && center_hz != last_center {
                    if let Some(w) = &mut wav {
                        let _ = w.set_center_frequency(center_hz);
                    }
                    last_center = center_hz;
                }
                // The WAV/stream timeline follows RTP timestamps; fill short
                // network gaps with silence before writing this packet.
                if pkt.gap_samples > 0 {
                    let silence = gap_silence(pkt.gap_samples, pkt.channels, pkt.rate.max(1));
                    write_samples(
                        &silence,
                        pkt.rate,
                        pkt.channels,
                        center_hz,
                        &wav_path,
                        &mut wav,
                        to_stdout,
                        &mut child,
                    );
                }
                write_samples(
                    &pkt.samples,
                    pkt.rate,
                    pkt.channels,
                    center_hz,
                    &wav_path,
                    &mut wav,
                    to_stdout,
                    &mut child,
                );
                if let Some(max) = max_packets {
                    if packets >= max {
                        break;
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("pcmrecord: {e}");
                break;
            }
        }
    }
    if let Some(w) = wav {
        let _ = w.finish();
    }
    if let Some(mut c) = child {
        drop(c.stdin.take());
        let _ = c.wait();
    }
    eprintln!("pcmrecord: {packets} packets");
}

/// Write interleaved f32 samples to the WAV file, stdout or child process.
/// The WAV header is created on the first write from the packet's actual
/// sample rate and channel count.
fn write_samples(
    samples: &[f32],
    rate: u32,
    channels: u8,
    center_hz: i64,
    wav_path: &Option<PathBuf>,
    wav: &mut Option<WavWriter>,
    to_stdout: bool,
    child: &mut Option<std::process::Child>,
) {
    if let Some(path) = wav_path {
        if wav.is_none() {
            // The caller only creates a WAV path when it has a first packet,
            // so rate/channels are meaningful here.
            match WavWriter::create_with_auxi(path, channels.max(1) as u16, rate.max(1), center_hz)
            {
                Ok(w) => {
                    eprintln!("pcmrecord: writing {}", path.display());
                    *wav = Some(w);
                }
                Err(e) => {
                    eprintln!("pcmrecord: {}: {e}", path.display());
                    exit(1);
                }
            }
        }
        if let Some(w) = wav {
            let _ = w.write_f32(samples);
        }
    } else if to_stdout {
        let mut out = io::stdout().lock();
        for &s in samples {
            let _ = out.write_all(&f32_to_i16_sat(s * 32768.0).to_le_bytes());
        }
        let _ = out.flush();
    } else if let Some(c) = child {
        if let Some(stdin) = &mut c.stdin {
            for &s in samples {
                let _ = stdin.write_all(&f32_to_i16_sat(s * 32768.0).to_le_bytes());
            }
            let _ = stdin.flush();
        }
    }
}
