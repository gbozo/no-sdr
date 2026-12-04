//! `pcmcat` — copy an RTP PCM stream to stdout (or a child process).

use std::io::Write;
use std::net::SocketAddr;
use std::process::{exit, Command, Stdio};

use ka9q_radio::config::Dictionary;
use ka9q_radio::netaudio::AudioStream;
use ka9q_radio::util::f32_to_i16_sat;

fn main() {
    let mut data = None;
    let mut iface = None;
    let mut rate = 24_000u32;
    let mut channels = 1u8;
    let mut exec = None;
    let mut config = None;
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
                println!("usage: pcmcat [-d GROUP] [--iface IF] [--exec CMD] [config.conf]");
                exit(0);
            }
            "-d" | "--data" => data = Some(need()),
            "--iface" => iface = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--channels" => channels = need().parse().unwrap_or(channels),
            "--exec" => exec = Some(need()),
            _ => config = Some(std::path::PathBuf::from(a)),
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
    loop {
        match stream.recv() {
            Ok(Some(pkt)) => {
                if let Some(c) = &mut child {
                    if let Some(stdin) = &mut c.stdin {
                        for &s in &pkt.samples {
                            let _ = stdin.write_all(&f32_to_i16_sat(s * 32768.0).to_le_bytes());
                        }
                        let _ = stdin.flush();
                    }
                } else {
                    let mut out = std::io::stdout().lock();
                    for &s in &pkt.samples {
                        if out
                            .write_all(&f32_to_i16_sat(s * 32768.0).to_le_bytes())
                            .is_err()
                        {
                            return;
                        }
                    }
                    let _ = out.flush();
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
