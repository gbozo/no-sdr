//! `aprsfeed` — forward AX.25/APRS RTP frames to an APRS-IS server.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::exit;
use std::time::Duration;

use ka9q_radio::ax25::{AprsPacket, Ax25Frame};
use ka9q_radio::multicast::{parse_dest, UdpReceiver};
use ka9q_radio::rtp::RtpHeader;
use ka9q_radio::PKTSIZE;

fn usage() {
    eprintln!(
        "aprsfeed {}\n\
         usage: aprsfeed [options] -I AX25_GROUP\n\
           -I, --ax25-in GROUP   input AX.25 RTP group\n\
           -S, --server HOST:PORT  APRS-IS server (default rotate.aprs2.net:14580)\n\
           -L, --login CALL-SSID   login callsign\n\
           -P, --passcode N        APRS-IS passcode (-1 for receive-only)\n\
           -F, --filter FILTER     APRS-IS filter\n\
           --iface IFACE\n\
           -v, --verbose\n",
        ka9q_radio::VERSION
    );
}

struct Feed {
    stream: TcpStream,
    reader: Option<BufReader<TcpStream>>,
}

impl Feed {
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
        eprintln!("aprsfeed: connected to {addr}");
        Some(Self {
            stream,
            reader: Some(reader),
        })
    }
    fn send(&mut self, line: &str) -> bool {
        if self.stream.write_all(line.as_bytes()).is_err()
            || self.stream.write_all(b"\r\n").is_err()
        {
            return false;
        }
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
    let mut iface = None;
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
            "-I" | "--ax25-in" => input = Some(need()),
            "-S" | "--server" => server = need(),
            "-L" | "--login" => login = need(),
            "-P" | "--passcode" => passcode = need(),
            "-F" | "--filter" => filter = Some(need()),
            "--iface" => iface = Some(need()),
            "-v" | "--verbose" => verbose = true,
            _ => input = Some(a),
        }
    }
    let Some(spec) = input else {
        eprintln!("aprsfeed: --ax25-in is required");
        exit(2);
    };
    let group = parse_dest(&spec, 5004).unwrap_or_else(|e| {
        eprintln!("aprsfeed: {e}");
        exit(1)
    });
    let recv = UdpReceiver::join(group, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("aprsfeed: {e}");
        exit(1)
    });
    let _ = recv.set_read_timeout(Some(Duration::from_millis(500)));
    let mut feed = Feed::connect(&server, &login, &passcode, filter.as_deref());
    let mut buf = [0u8; PKTSIZE];
    loop {
        match recv.recv(&mut buf) {
            Ok((n, _)) => {
                let Some((h, off)) = RtpHeader::parse(&buf[..n]) else {
                    continue;
                };
                let payload = &buf[off..n];
                let Some(frame) = Ax25Frame::parse(payload) else {
                    continue;
                };
                let line = frame.tnc2();
                if verbose || AprsPacket::parse(&frame).is_some() {
                    println!("{line}");
                }
                if let Some(f) = &mut feed {
                    if !f.send(&line) {
                        eprintln!("aprsfeed: disconnected, reconnecting");
                        feed = Feed::connect(&server, &login, &passcode, filter.as_deref());
                    }
                }
                let _ = h;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => eprintln!("aprsfeed: {e}"),
        }
    }
}
