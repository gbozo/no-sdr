//! `metadump` — dump ka9q-radio status beacons and their TLVs.

use std::net::SocketAddr;
use std::process::exit;
use std::time::{Duration, Instant};

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::parse_ssrc;
use ka9q_radio::modes::make_maddr;
use ka9q_radio::multicast::UdpReceiver;
use ka9q_radio::status::{
    decode_status, get_ssrc, ChannelStatus, FrontendStatus, PacketType, StatusType, TlvIter,
};
use ka9q_radio::{DEFAULT_MCAST_PORT, DEFAULT_STAT_PORT, PKTSIZE};

fn usage() {
    eprintln!(
        "metadump {}\n\
         usage: metadump [-s STATUS] [--iface IF] [-S SSRC|--all] [--raw] [--count N] [config.conf]\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut status = None;
    let mut iface = None;
    let mut raw = false;
    let mut count = 0usize;
    let mut config = None;
    let mut ssrc_filter: Option<u32> = None;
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
                println!("metadump {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-s" | "--status" => status = Some(need()),
            "-S" | "--ssrc" => {
                let v = need();
                match parse_ssrc(&v) {
                    Some(s) => ssrc_filter = Some(s),
                    None => {
                        eprintln!("metadump: invalid SSRC {v}");
                        exit(2);
                    }
                }
            }
            "-a" | "--all" => ssrc_filter = None,
            "--iface" => iface = Some(need()),
            "--raw" => raw = true,
            "--count" => count = need().parse().unwrap_or(0),
            _ if a.starts_with('-') => {
                eprintln!("metadump: unknown option {a}");
                usage();
                exit(2);
            }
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
    let bind = |port: u16| -> Option<UdpReceiver> {
        let local = SocketAddr::new(
            match group {
                SocketAddr::V4(_) => std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                SocketAddr::V6(_) => std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
            },
            port,
        );
        UdpReceiver::bind(
            local,
            group
                .ip()
                .is_multicast()
                .then(|| SocketAddr::new(group.ip(), port)),
            iface.as_deref(),
        )
        .ok()
    };
    let recv_ctl = bind(group.port());
    let recv_chan = bind(DEFAULT_STAT_PORT);
    let (Some(recv_ctl), Some(recv_chan)) = (recv_ctl, recv_chan) else {
        eprintln!("metadump: cannot bind status ports");
        exit(1);
    };
    for r in [&recv_ctl, &recv_chan] {
        let _ = r.set_read_timeout(Some(Duration::from_millis(250)));
    }
    let start = Instant::now();
    let mut seen = 0usize;
    let mut frontend = FrontendStatus::default();
    loop {
        for r in [&recv_ctl, &recv_chan] {
            let mut buf = [0u8; PKTSIZE];
            if let Ok((n, src)) = r.recv(&mut buf) {
                if n < 2 || buf[0] != PacketType::Status as u8 {
                    continue;
                }
                if let Some(want) = ssrc_filter {
                    if get_ssrc(&buf[..n]) != Some(want) {
                        continue;
                    }
                }
                seen += 1;
                let mut ch = ChannelStatus::default();
                let _ = decode_status(&buf[..n], &mut frontend, &mut ch);
                println!(
                    "{} from {} ssrc {:08x} {}",
                    start.elapsed().as_secs_f64(),
                    src,
                    ch.ssrc,
                    ch.demod_type.name()
                );
                if raw {
                    for t in TlvIter::new(&buf[1..n]) {
                        let name = StatusType::from_u8(t.ty)
                            .map(|x| x.as_str().to_string())
                            .unwrap_or_else(|| format!("type{}", t.ty));
                        let val = if t.value.len() <= 8 {
                            format!("{} ({} bytes)", t.as_u64(), t.value.len())
                        } else if let Some(s) = t.as_str() {
                            format!("{s:?}")
                        } else {
                            format!("{} bytes", t.value.len())
                        };
                        println!("  {:<22} {val}", name);
                    }
                } else {
                    println!(
                        "  {} {:.6} MHz {} bw {:.0}..{:.0} out {} Hz {}",
                        frontend.description,
                        ch.tune_freq / 1e6,
                        ch.demod_type.name(),
                        ch.filter_low,
                        ch.filter_high,
                        ch.output_samprate,
                        ch.output_encoding.name()
                    );
                }
                if count > 0 && seen >= count {
                    return;
                }
            }
        }
    }
}
