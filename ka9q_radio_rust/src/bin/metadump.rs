//! `metadump` — dump ka9q-radio status beacons and their TLVs.
//!
//! Matches `metadump.c` closely: optional active polling with a command tag,
//! SSRC/source filters, GPS-time formatting, stdin decoding, and passive
//! operation when no SSRC is selected.

use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::process::exit;
use std::time::{Duration, Instant};

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::parse_ssrc;
use ka9q_radio::modes::make_maddr;
use ka9q_radio::multicast::{parse_dest, UdpReceiver, UdpSender};
use ka9q_radio::status::{
    decode_status, get_ssrc, ChannelStatus, Encoder, FrontendStatus, PacketType, StatusType,
    TlvIter,
};
use ka9q_radio::util::gps_time_ns;
use ka9q_radio::{DEFAULT_MCAST_PORT, DEFAULT_STAT_PORT, GPS_EPOCH_UNIX, PKTSIZE};

fn usage() {
    eprintln!(
        "metadump {}\n\
         usage: metadump [-r RADIO] [-R retries] [-s SSRC|-a|--all] [-c COUNT]\n\
                        [-i SEC] [-v] [-n] [-t|--stdin] [-o SOURCE] [--raw] [--iface IF]\n\
                        [config.conf]\n\
           -r, --radio NAME      status/control group (also -s NAME)\n\
           -S, --ssrc SSRC       target SSRC and poll it\n\
           -a, --all             poll every channel (SSRC 0xffffffff)\n\
           -c, --count N         packets to dump (default 2; 0 = unlimited)\n\
           -i, --interval SEC    poll interval (default 1; 0 = passive)\n\
           -o, --source NAME     only accept status from this source\n\
           -t, --stdin           decode one packet from stdin\n\
           -n, --newline         accepted for C compatibility\n\
           -R, --retries N       accepted for C compatibility\n\
           -v, --verbose         diagnostics and poll events\n\
           --raw                 dump each TLV instead of the summary line\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut status = None;
    let mut iface = None;
    let mut raw = false;
    let mut count: i64 = 2;
    let mut config = None;
    let mut ssrc_filter: Option<u32> = None;
    let mut poll_ssrc: Option<u32> = None;
    let mut all = false;
    let mut interval = 1.0f64;
    let mut source = None;
    let mut verbose = 0u8;
    let mut stdin_mode = false;
    let mut _newline = false;
    let mut _retries = 0i32;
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
            "-t" | "--stdin" => stdin_mode = true,
            "-r" | "--radio" | "--status" => status = Some(need()),
            "-s" => {
                let v = need();
                // `-s` is SSRC in metadump.c but the status group in earlier
                // Rust versions.  Treat a numeric/0x value as an SSRC and
                // anything else as the group.
                match parse_ssrc(&v) {
                    Some(s) => {
                        ssrc_filter = Some(s);
                        poll_ssrc = Some(s);
                    }
                    None => status = Some(v),
                }
            }
            "-S" | "--ssrc" => {
                let v = need();
                match parse_ssrc(&v) {
                    Some(s) => {
                        ssrc_filter = Some(s);
                        poll_ssrc = Some(s);
                    }
                    None => {
                        eprintln!("metadump: invalid SSRC {v}");
                        exit(2);
                    }
                }
            }
            "-a" | "--all" => all = true,
            "-c" | "--count" => count = need().parse().unwrap_or(2),
            "-i" | "--interval" => interval = need().parse::<f64>().unwrap_or(1.0).abs(),
            "-o" | "--source" => source = Some(need()),
            "-n" | "--newline" => _newline = true,
            "-R" | "--retries" => _retries = need().parse::<i32>().unwrap_or(0).abs(),
            "-l" | "--locale" => {
                let _ = need();
            }
            "-v" | "--verbose" => verbose += 1,
            "--iface" => iface = Some(need()),
            "--raw" => raw = true,
            _ if a.starts_with('-') => {
                eprintln!("metadump: unknown option {a}");
                usage();
                exit(2);
            }
            _ => {
                if a.ends_with(".conf") || a.ends_with(".ini") {
                    config = Some(std::path::PathBuf::from(a));
                } else {
                    status = Some(a);
                }
            }
        }
    }
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if status.is_none() {
                status = Some(d.get_string("global", "status", "radiod.local").to_string());
            }
        }
    }
    if stdin_mode {
        decode_stdin();
        return;
    }
    if all {
        // Poll every channel.  Replies carry each channel's own SSRC, so do
        // not filter them by the 0xffffffff poll value.
        poll_ssrc = Some(u32::MAX);
        ssrc_filter = None;
        interval = interval.min(1.0);
    }
    let spec = status.unwrap_or_else(|| "radiod.local".into());
    let group = match parse_dest(&spec, DEFAULT_MCAST_PORT) {
        Ok(g) => g,
        Err(_) => SocketAddr::new(
            std::net::Ipv4Addr::from(make_maddr(&spec)).into(),
            DEFAULT_MCAST_PORT,
        ),
    };
    let source_addr = source
        .as_deref()
        .and_then(|s| parse_dest(s, 0).ok().or_else(|| s.parse().ok()));
    let source_ip = source_addr.map(|sa| sa.ip());
    if verbose > 0 {
        eprintln!("metadump: listening to {group}");
        if let Some(s) = &source {
            eprintln!("metadump: only accepting packets from {s}");
        }
    }
    // Listen on both the configured group port (Rust daemon front-end
    // status) and 5006 (C and Rust channel status).
    let timeout = if poll_ssrc.is_some() && interval > 0.0 {
        Duration::from_millis((interval * 500.0).clamp(5.0, 250.0) as u64)
    } else {
        Duration::from_millis(250)
    };
    let mut sockets = Vec::new();
    for port in [group.port(), DEFAULT_STAT_PORT] {
        if port == DEFAULT_STAT_PORT && group.port() == DEFAULT_STAT_PORT {
            continue;
        }
        let local = SocketAddr::new(
            match group {
                SocketAddr::V4(_) => IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                SocketAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
            },
            port,
        );
        let join = group
            .ip()
            .is_multicast()
            .then(|| SocketAddr::new(group.ip(), port));
        match UdpReceiver::bind_source(local, join, source_ip, iface.as_deref()) {
            Ok(r) => {
                let _ = r.set_read_timeout(Some(timeout));
                sockets.push(r);
            }
            Err(e) => {
                eprintln!("metadump: cannot bind {group} port {port}: {e}");
                exit(1);
            }
        }
    }
    if sockets.is_empty() {
        eprintln!("metadump: cannot bind status ports");
        exit(1);
    }
    // One sender socket is also the reply socket, so both C (group replies)
    // and Rust (unicast replies) daemons are covered.
    let mut poll_dests = Vec::new();
    for port in [group.port(), DEFAULT_STAT_PORT] {
        if port == DEFAULT_STAT_PORT && group.port() == DEFAULT_STAT_PORT {
            continue;
        }
        let mut dest = group;
        dest.set_port(port);
        poll_dests.push(dest);
    }
    let poll_sender = match UdpSender::new(group, 5, true, iface.as_deref()) {
        Ok(s) => {
            let _ = s.socket().set_read_timeout(Some(timeout));
            Some(s)
        }
        Err(e) => {
            eprintln!("metadump: cannot open poll socket: {e}");
            exit(1);
        }
    };
    let polling = poll_ssrc.is_some() && interval > 0.0;
    if verbose > 0 {
        if let Some(ssrc) = poll_ssrc {
            eprintln!("metadump: polling ssrc {ssrc:08x} every {interval:.1} s (count {count})");
        } else {
            eprintln!("metadump: no ssrc specified, waiting passively");
        }
    }
    let mut next_poll = Instant::now();
    let mut seen: i64 = 0;
    let mut frontend = FrontendStatus::default();
    loop {
        if polling && Instant::now() >= next_poll {
            let ssrc = poll_ssrc.unwrap_or(u32::MAX);
            let tag = random_tag();
            if let Some(sender) = &poll_sender {
                send_poll(sender, &poll_dests, ssrc, tag);
            }
            if verbose > 0 {
                eprintln!("metadump: poll ssrc {ssrc:08x} tag {tag:08x}");
            }
            next_poll = Instant::now() + Duration::from_secs_f64(interval);
        }
        let mut got_packet = false;
        for r in &sockets {
            let mut buf = [0u8; PKTSIZE];
            if let Ok((n, src)) = r.recv(&mut buf) {
                got_packet = true;
                if process_packet(
                    &buf[..n],
                    src,
                    raw,
                    &mut seen,
                    count,
                    source_ip,
                    ssrc_filter,
                    &mut frontend,
                ) {
                    return;
                }
            }
        }
        if polling {
            if let Some(sender) = &poll_sender {
                let mut buf = [0u8; PKTSIZE];
                if let Ok((n, src)) = sender.socket().recv_from(&mut buf) {
                    got_packet = true;
                    if process_packet(
                        &buf[..n],
                        src,
                        raw,
                        &mut seen,
                        count,
                        source_ip,
                        ssrc_filter,
                        &mut frontend,
                    ) {
                        return;
                    }
                }
            }
        }
        if !got_packet && !polling {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_packet(
    buf: &[u8],
    src: SocketAddr,
    raw: bool,
    seen: &mut i64,
    count: i64,
    source_ip: Option<IpAddr>,
    ssrc_filter: Option<u32>,
    frontend: &mut FrontendStatus,
) -> bool {
    if buf.len() < 2 {
        return false;
    }
    // Live dumping is for status beacons; this also drops our own looped-back
    // poll commands from the group.
    if buf[0] != PacketType::Status as u8 {
        return false;
    }
    if let Some(ip) = source_ip {
        if src.ip() != ip {
            return false;
        }
    }
    if let Some(want) = ssrc_filter {
        if get_ssrc(buf) != Some(want) {
            return false;
        }
    }
    *seen += 1;
    let mut ch = ChannelStatus::default();
    let _ = decode_status(buf, frontend, &mut ch);
    let cr = PacketType::from_u8(buf[0])
        .map(|p| match p {
            PacketType::Status => "STAT",
            PacketType::Command => "CMD",
        })
        .unwrap_or("?");
    println!("{} {} {}", format_gpstime(gps_time_ns() as i64), src, cr);
    if raw {
        print_tlvs(&buf[1..]);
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
    count > 0 && *seen >= count
}

fn random_tag() -> u32 {
    let mut tag = rand::random::<u32>();
    if tag == 0 {
        tag = 1;
    }
    tag
}

fn send_poll(sender: &UdpSender, dests: &[SocketAddr], ssrc: u32, tag: u32) {
    let mut e = Encoder::with_capacity(32);
    e.buf.push(PacketType::Command as u8);
    e.int64(StatusType::COMMAND_TAG, tag as u64);
    e.int32(StatusType::OUTPUT_SSRC, ssrc);
    e.eol();
    let packet = e.finish();
    for dest in dests {
        let _ = sender.socket().send_to(&packet, dest);
    }
}

fn decode_stdin() {
    let mut buf = vec![0u8; PKTSIZE];
    let n = std::io::stdin().read(&mut buf).unwrap_or(0);
    if n == 0 {
        return;
    }
    let cr = if buf[0] == PacketType::Status as u8 {
        "STAT"
    } else {
        "CMD"
    };
    println!(" {cr}");
    print_tlvs(&buf[1..n]);
}

fn print_tlvs(data: &[u8]) {
    for t in TlvIter::new(data) {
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
}

/// Format GPS nanoseconds as the C `format_gpstime()` string:
/// `Thu Dec 10 2026 00:30:00.123456 UTC`.
fn format_gpstime(gps_ns: i64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let unix_ns = gps_ns.saturating_sub(GPS_EPOCH_UNIX.saturating_mul(1_000_000_000));
    let secs = unix_ns.div_euclid(1_000_000_000);
    let usec = (unix_ns.rem_euclid(1_000_000_000) / 1000) as u32;
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::gmtime_r(&t as *const libc::time_t, &mut tm) }.is_null() {
        return format!("{gps_ns}");
    }
    let wday = (tm.tm_wday.clamp(0, 6)) as usize;
    let mon = (tm.tm_mon.clamp(0, 11)) as usize;
    format!(
        "{} {:02} {} {:4} {:02}:{:02}:{:02}.{:06} UTC",
        DAYS[wday],
        tm.tm_mday,
        MONTHS[mon],
        tm.tm_year + 1900,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        usec
    )
}
