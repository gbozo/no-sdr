//! `powers` — log front-end and channel power measurements from status
//! beacons as CSV.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::net::SocketAddr;
use std::process::exit;
use std::time::{Duration, Instant};

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::channel_snr;
use ka9q_radio::modes::make_maddr;
use ka9q_radio::multicast::UdpReceiver;
use ka9q_radio::status::{decode_status, ChannelStatus, FrontendStatus, PacketType};
use ka9q_radio::util::{gps_time_ns, power2dB};
use ka9q_radio::{DEFAULT_MCAST_PORT, DEFAULT_STAT_PORT, PKTSIZE};

fn main() {
    let mut status = None;
    let mut iface = None;
    let mut csv = None;
    let mut duration = None;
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
                println!("usage: powers [-s STATUS] [-o CSV] [--duration SEC] [config.conf]");
                exit(0);
            }
            "-s" | "--status" => status = Some(need()),
            "--iface" => iface = Some(need()),
            "-o" | "--csv" => csv = Some(need()),
            "--duration" => duration = Some(need().parse::<f64>().unwrap_or(0.0)),
            _ => config = Some(std::path::PathBuf::from(a)),
        }
    }
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if status.is_none() {
                status = Some(d.get_string("global", "status", "radiod.local").to_string());
            }
        }
    }
    let spec = status.unwrap_or_else(|| "radiod.local".into());
    let group = match ka9q_radio::multicast::parse_dest(&spec, DEFAULT_MCAST_PORT) {
        Ok(g) => g,
        Err(_) => SocketAddr::new(
            std::net::Ipv4Addr::from(make_maddr(&spec)).into(),
            DEFAULT_MCAST_PORT,
        ),
    };
    let local = |port| {
        SocketAddr::new(
            match group {
                SocketAddr::V4(_) => std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                SocketAddr::V6(_) => std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
            },
            port,
        )
    };
    let join = group
        .ip()
        .is_multicast()
        .then(|| SocketAddr::new(group.ip(), group.port()));
    let recv_ctl =
        UdpReceiver::bind(local(group.port()), join, iface.as_deref()).unwrap_or_else(|e| {
            eprintln!("powers: {e}");
            exit(1)
        });
    // When the caller names the status port explicitly, recv_ctl already
    // covers it; a second socket on the same port would split the datagrams.
    let recv_chan = if group.port() == DEFAULT_STAT_PORT {
        None
    } else {
        let join2 = group
            .ip()
            .is_multicast()
            .then(|| SocketAddr::new(group.ip(), DEFAULT_STAT_PORT));
        Some(
            UdpReceiver::bind(local(DEFAULT_STAT_PORT), join2, iface.as_deref()).unwrap_or_else(
                |e| {
                    eprintln!("powers: {e}");
                    exit(1)
                },
            ),
        )
    };
    let mut sockets = vec![recv_ctl];
    sockets.extend(recv_chan);
    for r in &sockets {
        let _ = r.set_read_timeout(Some(Duration::from_millis(250)));
    }
    let mut out: Box<dyn Write> = match &csv {
        Some(path) => match File::create(path) {
            Ok(f) => Box::new(BufWriter::new(f)),
            Err(e) => {
                eprintln!("powers: {path}: {e}");
                exit(1);
            }
        },
        None => Box::new(std::io::stdout()),
    };
    let _ = writeln!(
        out,
        "gps_ns,ssrc,freq_mhz,bb_power_db,n0_db,output_db,if_power_db,snr_db"
    );
    let start = Instant::now();
    let mut frontend = FrontendStatus::default();
    loop {
        if let Some(d) = duration {
            if d > 0.0 && start.elapsed().as_secs_f64() >= d {
                break;
            }
        }
        for r in &sockets {
            let mut buf = [0u8; PKTSIZE];
            if let Ok((n, _)) = r.recv(&mut buf) {
                if n < 2 || buf[0] != PacketType::Status as u8 {
                    continue;
                }
                let mut ch = ChannelStatus::default();
                let _ = decode_status(&buf[..n], &mut frontend, &mut ch);
                if ch.ssrc != 0 {
                    let snr = channel_snr(&ch);
                    let _ = writeln!(
                        out,
                        "{},{:08x},{:.6},{:.2},{:.2},{:.2},{:.2},{:.2}",
                        if ch.clocktime != 0 {
                            ch.clocktime as u64
                        } else {
                            gps_time_ns()
                        },
                        ch.ssrc,
                        ch.tune_freq / 1e6,
                        power2dB(ch.bb_power),
                        power2dB(ch.n0),
                        power2dB(ch.output_level),
                        power2dB(frontend.if_power),
                        snr
                    );
                    let _ = out.flush();
                }
            }
        }
    }
}
