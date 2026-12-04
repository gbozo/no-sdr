//! `aprs` — decode APRS/AX.25 from PCM RTP, print it, and optionally feed an
//! APRS-IS server.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::exit;
use std::time::Duration;

use ka9q_radio::afsk::AfskBank;
use ka9q_radio::audio::stereo_to_mono;
use ka9q_radio::ax25::{AprsPacket, Ax25Frame};
use ka9q_radio::multicast::parse_dest;
use ka9q_radio::netaudio::AudioStream;

fn usage() {
    eprintln!(
        "aprs {}\n\
         usage: aprs [options] -I PCM_GROUP\n\
           -I, --pcm-in GROUP    input PCM multicast group\n\
           -S, --server HOST:PORT  APRS-IS server (default rotate.aprs2.net:14580)\n\
           -L, --login CALL-SSID   login callsign\n\
           -P, --passcode N        APRS-IS passcode (-1 for receive-only)\n\
           -F, --filter FILTER     APRS-IS filter\n\
           --rate HZ               input sample rate hint\n\
           --iface IFACE           network interface\n\
           --no-feed               decode only, do not connect\n\
           -v, --verbose\n",
        ka9q_radio::VERSION
    );
}

struct AprsIs {
    stream: TcpStream,
    reader: Option<BufReader<TcpStream>>,
}

impl AprsIs {
    fn connect(host: &str, login: &str, passcode: &str, filter: Option<&str>) -> Option<Self> {
        let addr = host.to_socket_addrs().ok()?.next()?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .ok()?;
        let mut line = format!("user {login} pass {passcode} vers ka9q-radio-rust 0.1");
        if let Some(f) = filter {
            line.push_str(" filter ");
            line.push_str(f);
        }
        line.push_str("\r\n");
        stream.write_all(line.as_bytes()).ok()?;
        let reader = BufReader::new(stream.try_clone().ok()?);
        eprintln!("aprs: connected to {addr}");
        Some(Self {
            stream,
            reader: Some(reader),
        })
    }

    fn send(&mut self, line: &str) -> bool {
        if self.stream.write_all(line.as_bytes()).is_err() {
            return false;
        }
        if self.stream.write_all(b"\r\n").is_err() {
            return false;
        }
        // Drain server notices so the kernel buffer does not fill.
        if let Some(r) = &mut self.reader {
            let mut s = String::new();
            let _ = r.read_line(&mut s);
        }
        true
    }
}

fn main() {
    let mut input = None;
    let mut server = "rotate.aprs2.net:14580".to_string();
    let mut login = "N0CALL".to_string();
    let mut passcode = "-1".to_string();
    let mut filter = None;
    let mut rate = 24_000u32;
    let mut iface = None;
    let mut feed = true;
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
                println!("aprs {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-I" | "--pcm-in" => input = Some(need()),
            "-S" | "--server" => server = need(),
            "-L" | "--login" => login = need(),
            "-P" | "--passcode" => passcode = need(),
            "-F" | "--filter" => filter = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--iface" => iface = Some(need()),
            "--no-feed" => feed = false,
            "-v" | "--verbose" => verbose = true,
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => input = Some(a),
        }
    }
    let Some(spec) = input else {
        eprintln!("aprs: --pcm-in is required");
        exit(2);
    };
    let dest = parse_dest(&spec, 5004).unwrap_or_else(|e| {
        eprintln!("aprs: {e}");
        exit(1)
    });
    let mut stream = AudioStream::join(dest, iface.as_deref(), rate, 1).unwrap_or_else(|e| {
        eprintln!("aprs: {e}");
        exit(1)
    });
    let mut bank = AfskBank::new(rate);
    let mut is: Option<AprsIs> = None;
    if feed {
        is = AprsIs::connect(&server, &login, &passcode, filter.as_deref());
        if is.is_none() {
            eprintln!("aprs: could not connect to {server}; continuing offline");
        }
    }
    loop {
        match stream.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(pkt)) => {
                let mono = if pkt.channels == 2 {
                    stereo_to_mono(&pkt.samples)
                } else {
                    pkt.samples.clone()
                };
                for raw in bank.push_samples(&mono) {
                    let Some(frame) = Ax25Frame::parse(&raw) else {
                        continue;
                    };
                    if let Some(p) = AprsPacket::parse(&frame) {
                        println!(
                            "{} lat={} lon={} {}",
                            p.source,
                            p.latitude
                                .map(|v| format!("{v:.5}"))
                                .unwrap_or_else(|| "-".into()),
                            p.longitude
                                .map(|v| format!("{v:.5}"))
                                .unwrap_or_else(|| "-".into()),
                            p.comment
                        );
                        if verbose {
                            println!("  {}", frame.tnc2());
                        }
                        if let Some(conn) = &mut is {
                            if !conn.send(&frame.tnc2()) {
                                eprintln!("aprs: feed disconnected, reconnecting");
                                is = AprsIs::connect(&server, &login, &passcode, filter.as_deref());
                            }
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("aprs: {e}"),
        }
    }
}
