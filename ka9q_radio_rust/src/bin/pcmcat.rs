//! `pcmcat` — copy an RTP PCM stream to stdout (or a child process).
//!
//! The C version is obsolete in favour of `pcmrecord --stdout`, but it is
//! still useful for piping a single stream.  Options mirror the C tool:
//! `-s/--ssrc`, `-q/--quiet`, `-v/--verbose` and `-V/--version`.

use std::io::Write;
use std::net::SocketAddr;
use std::process::{exit, Command, Stdio};

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::parse_ssrc;
use ka9q_radio::netaudio::{gap_silence, AudioStream};
use ka9q_radio::util::f32_to_i16_sat;

fn usage() {
    eprintln!(
        "pcmcat {}\n\
         usage: pcmcat [-h] [-v] [-q] [-s SSRC] [-b 0|1] [--exec CMD] [-d GROUP] [config.conf]\n\
         mcast_address may also be given as a positional argument\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut data = None;
    let mut iface = None;
    let mut rate = 24_000u32;
    let mut channels = 1u8;
    let mut exec = None;
    let mut config = None;
    let mut ssrc_filter: Option<u32> = None;
    let mut byte_order: Option<bool> = None; // true = big endian
    let mut quiet = false;
    let mut verbose = 0u8;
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
                println!("pcmcat {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-v" | "--verbose" => verbose += 1,
            "-q" | "--quiet" => quiet = true,
            "-s" | "--ssrc" => {
                let v = need();
                match parse_ssrc(&v) {
                    Some(s) => ssrc_filter = Some(s),
                    None => {
                        eprintln!("pcmcat: invalid SSRC {v}");
                        exit(2);
                    }
                }
            }
            "-b" | "--byteswap" => {
                // C's -b argument selects byte order explicitly; without it
                // the RTP payload type decides.
                byte_order = Some(need() != "0");
            }
            "-d" | "--data" => data = Some(need()),
            "--iface" => iface = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--channels" => channels = need().parse().unwrap_or(channels),
            "--exec" => exec = Some(need()),
            _ if a.starts_with('-') => {
                eprintln!("pcmcat: unknown option {a}");
                usage();
                exit(2);
            }
            _ => {
                if data.is_some() {
                    eprintln!("pcmcat: only one multicast address may be given");
                    exit(2);
                }
                // The C tool takes the multicast address as a positional
                // argument; keep accepting an INI path as a convenience.
                if a.ends_with(".conf") || a.ends_with(".ini") {
                    config = Some(std::path::PathBuf::from(a));
                } else {
                    data = Some(a);
                }
            }
        }
    }
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if data.is_none() {
                data = d
                    .get("default", "data")
                    .map(str::to_string)
                    .or_else(|| d.get("global", "data").map(str::to_string));
            }
        }
    }
    let Some(spec) = data else {
        eprintln!("pcmcat: no data group");
        exit(2);
    };
    let dest: SocketAddr = ka9q_radio::multicast::parse_dest(&spec, ka9q_radio::DEFAULT_RTP_PORT)
        .unwrap_or_else(|e| {
            eprintln!("pcmcat: {e}");
            exit(1)
        });
    let mut stream =
        AudioStream::join(dest, iface.as_deref(), rate, channels).unwrap_or_else(|e| {
            eprintln!("pcmcat: {e}");
            exit(1)
        });
    let mut child = exec.map(|cmd| {
        let mut parts = cmd.split_whitespace();
        let prog = parts.next().unwrap_or("aplay");
        Command::new(prog)
            .args(parts)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| {
                eprintln!("pcmcat: {cmd}: {e}");
                exit(1)
            })
    });
    let mut first = true;
    loop {
        match stream.recv() {
            Ok(Some(pkt)) => {
                if let Some(want) = ssrc_filter {
                    if pkt.ssrc != want {
                        continue;
                    }
                }
                if first && !quiet {
                    eprintln!(
                        "pcmcat: new session from ssrc {:08x}, payload type {}, {} Hz, {} channel(s), {}",
                        pkt.ssrc,
                        pkt.payload_type,
                        pkt.rate,
                        pkt.channels,
                        stream.encoding.name()
                    );
                    first = false;
                }
                if verbose > 1 {
                    eprintln!(
                        "pcmcat: seq {} ts {} pt {} {} samples",
                        pkt.sequence,
                        pkt.timestamp,
                        pkt.payload_type,
                        pkt.samples.len()
                    );
                }
                let be = byte_order
                    .unwrap_or(matches!(stream.encoding, ka9q_radio::rtp::Encoding::S16Be));
                if pkt.gap_samples > 0 {
                    let silence = gap_silence(pkt.gap_samples, pkt.channels, pkt.rate.max(1));
                    if verbose > 1 {
                        eprintln!("pcmcat: padding {} gap samples", silence.len());
                    }
                    if !emit(&silence, &mut child, be) {
                        return;
                    }
                }
                if !emit(&pkt.samples, &mut child, be) {
                    return;
                }
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
    if let Some(mut c) = child {
        drop(c.stdin.take());
        let _ = c.wait();
    }
}

/// Write interleaved f32 samples as S16LE to the child or stdout.  Returns
/// false when stdout is closed.
fn emit(samples: &[f32], child: &mut Option<std::process::Child>, big_endian: bool) -> bool {
    if let Some(c) = child {
        if let Some(stdin) = &mut c.stdin {
            for &s in samples {
                let v = f32_to_i16_sat(s * 32768.0);
                let b = if big_endian {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                };
                let _ = stdin.write_all(&b);
            }
            let _ = stdin.flush();
        }
        true
    } else {
        let mut out = std::io::stdout().lock();
        for &s in samples {
            let v = f32_to_i16_sat(s * 32768.0);
            let b = if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            if out.write_all(&b).is_err() {
                return false;
            }
        }
        let _ = out.flush();
        true
    }
}
