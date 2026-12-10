//! `powers` — spectrum power measurements from a ka9q-radio SPECT_DEMOD
//! channel, in the `rtl_power` CSV style used by `powers.c`.
//!
//! The default mode creates/selects a spectrum channel with command packets,
//! polls it with a unique command tag, matches the reply by SSRC/tag, decodes
//! `BIN_DATA` (linear power floats), averages the requested number of FFTs
//! and prints one CSV line per update.
//!
//! `--status-csv` keeps the older status-beacon power logger as a fallback.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::time::{Duration, Instant};

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::{parse_ssrc, ControlClient};
use ka9q_radio::modes::make_maddr;
use ka9q_radio::multicast::{set_multicast_all, UdpReceiver};
use ka9q_radio::status::{
    decode_status, ChannelStatus, DemodType, FrontendStatus, PacketType, StatusType,
};
use ka9q_radio::util::{gps_time_ns, power2dB};
use ka9q_radio::{DEFAULT_MCAST_PORT, DEFAULT_STAT_PORT, GPS_EPOCH_UNIX, PKTSIZE};

struct SpectrumArgs {
    target: String,
    iface: Option<String>,
    ssrc: u32,
    average: u32,
    bins: i32,
    count: i64,
    crossover: f32,
    details: bool,
    frequency: Option<f64>,
    interval: f64,
    source_ip: Option<std::net::IpAddr>,
    timeout: f64,
    verbose: u8,
    rbw: f32,
}

struct LegacyArgs {
    status: String,
    csv: Option<String>,
    duration: Option<f64>,
    iface: Option<String>,
}

struct RawArgs {
    legacy: bool,
    s_value: Option<String>,
    o_value: Option<String>,
    status_group: Option<String>,
    csv: Option<String>,
    average: u32,
    bins: i32,
    count: i64,
    crossover: f32,
    details: bool,
    frequency: Option<f64>,
    interval: f64,
    timeout: f64,
    verbose: u8,
    rbw: f32,
    duration: Option<f64>,
    iface: Option<String>,
    config: Option<PathBuf>,
    target: Option<String>,
}

/// `-f/--frequency`: C `powers.c` does `fabs(parse_frequency(optarg,true))`.
fn parse_freq_arg(s: &str) -> Option<f64> {
    ka9q_radio::config::parse_frequency(s, true).map(f64::abs)
}

fn usage() {
    eprintln!(
        "powers {}\n\
         Spectrum mode (default), compatible with powers.c:\n\
           powers [-v] [-V] [-f FREQ] [-w RBW] [-b BINS] [-a AVG] [-c COUNT]\n\
                  [-i INTERVAL] [-T TIMEOUT] [-d] -s SSRC TARGET [-o SOURCE]\n\
           -f, --frequency FREQ   tune frequency (Hz or 14.074m)\n\
           -w, --bin-width HZ     requested resolution bandwidth\n\
           -b, --bins N           requested bin count\n\
           -a, --average N        FFTs to average (default 1)\n\
           -c, --count N          updates (default 1; <=0 = forever)\n\
           -C, --crossover HZ     wide/narrow crossover (default 200)\n\
           -i, --interval SEC     seconds between updates (default 5)\n\
           -T, --timeout SEC      reply timeout (default 1)\n\
           -d, --details          bin index/frequency/dB lines\n\
           -s, --ssrc SSRC        channel SSRC (default random)\n\
           -o, --source NAME      only accept status from this source (kernel SSM when possible)\n\
           --iface IFACE          multicast interface\n\
         Legacy status logger:\n\
           powers --status-csv [--status-group NAME] [--csv FILE]\n\
                  [--duration SEC] [--iface IF] [config.conf]\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut raw = RawArgs {
        legacy: false,
        s_value: None,
        o_value: None,
        status_group: None,
        csv: None,
        average: 1,
        bins: 0,
        count: 1,
        crossover: 200.0,
        details: false,
        frequency: None,
        interval: 5.0,
        timeout: 1.0,
        verbose: 0,
        rbw: 0.0,
        duration: None,
        iface: None,
        config: None,
        target: None,
    };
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
                println!("powers {}", ka9q_radio::VERSION);
                exit(0);
            }
            "--status-csv" | "--legacy" => raw.legacy = true,
            "-a" | "--average" => raw.average = need().parse::<i64>().unwrap_or(1).abs() as u32,
            "-b" | "--bins" => raw.bins = need().parse::<i64>().unwrap_or(0).abs() as i32,
            "-c" | "--count" => raw.count = need().parse().unwrap_or(1),
            "-C" | "--crossover" => raw.crossover = need().parse::<f32>().unwrap_or(200.0).abs(),
            "-d" | "--details" => raw.details = true,
            "-f" | "--frequency" => {
                let v = need();
                // C powers uses fabs(parse_frequency(optarg, true)).
                raw.frequency = parse_freq_arg(&v);
            }
            "-i" | "--interval" => raw.interval = need().parse::<f64>().unwrap_or(5.0).abs(),
            "-o" | "--source" => raw.o_value = Some(need()),
            "--csv" => raw.csv = Some(need()),
            "-s" | "--ssrc" => raw.s_value = Some(need()),
            "--status-group" => raw.status_group = Some(need()),
            "-T" | "--timeout" => raw.timeout = need().parse::<f64>().unwrap_or(1.0).abs(),
            "-v" | "--verbose" => raw.verbose += 1,
            "-w" | "--bin-width" => raw.rbw = need().parse::<f32>().unwrap_or(0.0).abs(),
            "--duration" => raw.duration = Some(need().parse::<f64>().unwrap_or(0.0)),
            "--iface" => raw.iface = Some(need()),
            _ if a.starts_with('-') => {
                eprintln!("powers: unknown option {a}");
                usage();
                exit(2);
            }
            _ => {
                if a.ends_with(".conf") || a.ends_with(".ini") {
                    raw.config = Some(PathBuf::from(a));
                } else {
                    raw.target = Some(a);
                }
            }
        }
    }

    // Support the old `powers -s STATUS [-o file.csv]` spelling when the
    // `-s` value clearly is not an SSRC, or when legacy-only options appear.
    if !raw.legacy {
        if raw.csv.is_some() || raw.status_group.is_some() || raw.duration.is_some() {
            raw.legacy = true;
        } else if let Some(s) = &raw.s_value {
            if parse_ssrc(s).is_none() {
                if raw
                    .o_value
                    .as_deref()
                    .map_or(false, |o| o.ends_with(".csv"))
                {
                    raw.legacy = true;
                } else if raw.target.is_none() {
                    raw.target = Some(s.clone());
                    raw.s_value = None;
                }
            }
        }
    }

    if raw.legacy {
        let status = raw
            .status_group
            .or(raw.s_value)
            .or(raw.target)
            .or_else(|| raw.config.as_deref().and_then(status_from_config))
            .unwrap_or_else(|| "radiod.local".to_string());
        let csv = raw.csv.or(raw.o_value);
        let args = LegacyArgs {
            status,
            csv,
            duration: raw.duration,
            iface: raw.iface,
        };
        if let Err(e) = run_legacy(args) {
            eprintln!("powers: {e}");
            exit(1);
        }
        return;
    }

    let target = raw
        .status_group
        .or(raw.target)
        .or_else(|| raw.config.as_deref().and_then(status_from_config))
        .unwrap_or_else(|| {
            eprintln!("powers: specify a status/control group");
            usage();
            exit(2);
        });
    let ssrc = match raw.s_value.as_deref() {
        Some(v) => match parse_ssrc(v) {
            Some(s) => s,
            None => {
                eprintln!("powers: invalid SSRC {v}");
                exit(2);
            }
        },
        None => {
            let mut s = rand::random::<u32>();
            if s == 0 || s == u32::MAX {
                s = 12_345_678;
            }
            s
        }
    };
    let source_ip = raw.o_value.as_deref().and_then(|s| {
        ka9q_radio::multicast::parse_dest(s, 0)
            .ok()
            .map(|sa| sa.ip())
            .or_else(|| s.parse().ok())
    });
    let args = SpectrumArgs {
        target,
        iface: raw.iface,
        ssrc,
        average: raw.average.max(1),
        bins: raw.bins,
        count: raw.count,
        crossover: raw.crossover,
        details: raw.details,
        frequency: raw.frequency,
        interval: raw.interval,
        source_ip,
        timeout: raw.timeout.max(0.05),
        verbose: raw.verbose,
        rbw: raw.rbw,
    };
    if let Err(e) = run_spectrum(args) {
        eprintln!("powers: {e}");
        exit(1);
    }
}

fn status_from_config(path: &Path) -> Option<String> {
    Dictionary::load(path)
        .ok()
        .map(|d| d.get_string("global", "status", "radiod.local").to_string())
}

// ---------------------------------------------------------------------------
// Spectrum mode
// ---------------------------------------------------------------------------

struct SpectrumReply {
    gps_ns: i64,
    freq: f64,
    rbw: f32,
    bins: Vec<f32>,
}

fn run_spectrum(args: SpectrumArgs) -> Result<(), String> {
    let mut client =
        ControlClient::connect_filtered(&args.target, args.iface.as_deref(), args.source_ip)
            .map_err(|e| format!("{e}"))?;
    client.verbose = args.verbose;
    if let Some(ip) = args.source_ip {
        if args.verbose > 0 {
            eprintln!("powers: source filter {ip} (kernel SSM when available)");
        }
    }

    // C limits wideband averaging to the ~80 ms A/D ring and divides the
    // requested average into that many pieces.
    let wideband = args.rbw > args.crossover;
    let averaging_time = if args.rbw > 0.0 {
        args.average as f32 / args.rbw
    } else {
        f32::INFINITY
    };
    let mut pieces = 1u32;
    if wideband && averaging_time > 0.08 {
        let piece_average = (0.08 * args.rbw).floor() as u32;
        if piece_average > 0 {
            pieces = (args.average / piece_average).max(1);
        }
    }

    let mut remaining = args.count;
    let mut setup_done = false;
    loop {
        let reply = acquire_spectrum(&mut client, &args, !setup_done)?;
        setup_done = true;
        let mut bins = reply.bins;
        let scale = 1.0 / pieces as f32;
        if pieces > 1 {
            for p in &mut bins {
                *p *= scale;
            }
        }
        print_spectrum(reply.gps_ns, reply.freq, reply.rbw, &bins, args.details);
        if remaining > 0 {
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
        if args.interval > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(args.interval));
        }
    }
    Ok(())
}

fn acquire_spectrum(
    client: &mut ControlClient,
    args: &SpectrumArgs,
    send_setup: bool,
) -> Result<SpectrumReply, String> {
    let target_avg = args.average.max(1);
    // C limits wideband averaging to the A/D ring (about 80 ms) and splits
    // the requested average into pieces.
    let averaging_time = if args.rbw > 0.0 {
        args.average as f32 / args.rbw
    } else {
        f32::INFINITY
    };
    let request_avg = if args.rbw > args.crossover && averaging_time > 0.08 {
        ((0.08 * args.rbw).floor() as u32).clamp(1, target_avg)
    } else {
        target_avg
    };
    let mut powers: Vec<f32> = Vec::new();
    let mut tot_avg = 0u32;
    let mut attempt = 0u32;
    loop {
        let mut tag = rand::random::<u32>();
        if tag == 0 {
            tag = 1;
        }
        // Rust radiod restarts a spectrum channel whenever BIN_COUNT,
        // RESOLUTION_BW, CROSSOVER, SPECTRUM_AVG or SPECTRUM_OVERLAP are
        // applied.  Send them only for the initial setup (and occasionally
        // as a recovery attempt) so repeated polls don't reset the FFT
        // averaging before it can produce BIN_DATA.
        let do_setup = (attempt == 0 && send_setup) || attempt % 4 == 3;
        client
            .send_raw(args.ssrc, tag as u64, |e| {
                e.int(StatusType::DEMOD_TYPE, DemodType::Spectrum as i64);
                // C uses twice the polling interval in 50 Hz blocks.
                e.int(StatusType::LIFETIME, (args.interval * 2.0 * 50.0) as i64);
                if let Some(f) = args.frequency {
                    e.double(StatusType::RADIO_FREQUENCY, f);
                }
                if do_setup {
                    if args.bins > 0 {
                        e.int(StatusType::BIN_COUNT, args.bins as i64);
                    }
                    if args.rbw > 0.0 {
                        e.float(StatusType::RESOLUTION_BW, args.rbw);
                    }
                    e.float(StatusType::CROSSOVER, args.crossover);
                    e.int(StatusType::SPECTRUM_AVG, request_avg as i64);
                    e.float(StatusType::SPECTRUM_OVERLAP, 0.0);
                }
            })
            .map_err(|e| format!("{e}"))?;
        attempt += 1;

        let deadline = Instant::now() + Duration::from_secs_f64(args.timeout);
        let mut got: Option<ChannelStatus> = None;
        while Instant::now() < deadline {
            if let Some(ev) = client.recv() {
                if let Some(ip) = args.source_ip {
                    if ev.source.ip() != ip {
                        continue;
                    }
                }
                let Some(ch) = ev.channel else { continue };
                if ch.ssrc != args.ssrc {
                    continue;
                }
                // Match the command tag when the daemon echoes it; accept a
                // periodic status packet with tag 0 as a fallback.
                if ch.tag != tag as u64 && ch.tag != 0 {
                    continue;
                }
                if ch.demod_type != DemodType::Spectrum || ch.spectrum.bins.is_empty() {
                    continue;
                }
                got = Some(ch);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let Some(ch) = got else {
            if args.verbose > 0 {
                eprintln!(
                    "powers: no spectrum reply for ssrc {:08x}, retrying",
                    args.ssrc
                );
            }
            continue;
        };
        let n = ch.spectrum.bins.len();
        if powers.len() < n {
            powers.resize(n, 0.0);
        }
        for (i, &p) in ch.spectrum.bins.iter().enumerate() {
            if p.is_finite() {
                powers[i] += p;
            }
        }
        let avg = ch.spectrum.fft_avg.max(1) as u32;
        tot_avg = tot_avg.saturating_add(avg);
        if tot_avg >= target_avg {
            let rbw = if ch.spectrum.rbw > 0.0 {
                ch.spectrum.rbw
            } else {
                args.rbw
            };
            return Ok(SpectrumReply {
                gps_ns: if ch.clocktime != 0 {
                    ch.clocktime
                } else {
                    gps_time_ns() as i64
                },
                freq: ch.tune_freq,
                rbw,
                bins: powers,
            });
        }
        // Wait for fresh A/D data before asking for the next piece.
        if ch.spectrum.rbw > 0.0 {
            let wait = avg as f64 / ch.spectrum.rbw as f64;
            if wait > 0.0 && wait < 10.0 {
                std::thread::sleep(Duration::from_secs_f64(wait));
            }
        }
    }
}

fn print_spectrum(gps_ns: i64, freq: f64, rbw: f32, bins: &[f32], details: bool) {
    let n = bins.len();
    if n == 0 {
        return;
    }
    // FFT order is DC, positive frequencies, negative frequencies.  Emit
    // negative-frequency bins first as C powers does.
    let first_neg = (n + 1) / 2;
    let base = freq - rbw as f64 * (n / 2) as f64;
    let lowest = bins
        .iter()
        .copied()
        .filter(|p| *p > 0.0 && p.is_finite())
        .fold(f32::INFINITY, f32::min);
    let min_db = if lowest.is_finite() {
        power2dB(lowest)
    } else {
        0.0
    };
    let db = |p: f32| {
        if p == 0.0 || !p.is_finite() {
            min_db
        } else {
            power2dB(p)
        }
    };
    if details {
        println!("{},", format_gps_iso8601(gps_ns));
        let mut f = base;
        for i in first_neg..n {
            println!("{} {:.6} {:.2}", i, f, db(bins[i]));
            f += rbw as f64;
        }
        for i in 0..first_neg {
            println!("{} {:.6} {:.2}", i, f, db(bins[i]));
            f += rbw as f64;
        }
        return;
    }
    print!("{},", format_gps_iso8601(gps_ns));
    print!(
        " {:.0}, {:.0}, {:.0}, {}",
        base,
        base + rbw as f64 * (n as f64 - 1.0),
        rbw,
        n
    );
    for i in first_neg..n {
        print!(", {:.2}", db(bins[i]));
    }
    for i in 0..first_neg {
        print!(", {:.2}", db(bins[i]));
    }
    println!();
}

/// Format GPS nanoseconds as `YYYY-MM-DD, HH:MM:SS` in UTC.
fn format_gps_iso8601(gps_ns: i64) -> String {
    let unix_secs =
        gps_ns.saturating_sub(GPS_EPOCH_UNIX.saturating_mul(1_000_000_000)) / 1_000_000_000;
    let t = unix_secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::gmtime_r(&t as *const libc::time_t, &mut tm) };
    if ok.is_null() {
        return format!("{unix_secs}");
    }
    format!(
        "{:04}-{:02}-{:02}, {:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

// ---------------------------------------------------------------------------
// Legacy status-beacon CSV logger
// ---------------------------------------------------------------------------

fn run_legacy(args: LegacyArgs) -> Result<(), String> {
    let group = match ka9q_radio::multicast::parse_dest(&args.status, DEFAULT_MCAST_PORT) {
        Ok(g) => g,
        Err(_) => SocketAddr::new(
            std::net::Ipv4Addr::from(make_maddr(&args.status)).into(),
            DEFAULT_MCAST_PORT,
        ),
    };
    // A unicast status address has no multicast group to join and may share
    // the status port with radiod and other listeners (SO_REUSEPORT makes
    // delivery to a passive socket a coin toss).  Poll the control group
    // instead, which gives deterministic unicast replies.
    if !group.ip().is_multicast() {
        return run_legacy_polling(&args);
    }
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
    let recv_ctl = UdpReceiver::bind(local(group.port()), join, args.iface.as_deref())
        .map_err(|e| format!("{e}"))?;
    let recv_chan = if group.port() == DEFAULT_STAT_PORT {
        None
    } else {
        let join2 = group
            .ip()
            .is_multicast()
            .then(|| SocketAddr::new(group.ip(), DEFAULT_STAT_PORT));
        Some(
            UdpReceiver::bind(local(DEFAULT_STAT_PORT), join2, args.iface.as_deref())
                .map_err(|e| format!("{e}"))?,
        )
    };
    let mut sockets = vec![recv_ctl];
    sockets.extend(recv_chan);
    for r in &sockets {
        let _ = set_multicast_all(r.socket(), false);
        let _ = r.set_read_timeout(Some(Duration::from_millis(250)));
    }
    let mut out = legacy_csv(&args)?;
    let _ = writeln!(
        out,
        "gps_ns,ssrc,freq_mhz,bb_power_db,n0_db,output_db,if_power_db,snr_db"
    );
    let start = Instant::now();
    let mut frontend = FrontendStatus::default();
    loop {
        if let Some(d) = args.duration {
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
                    write_legacy_row(&mut out, &ch, &frontend);
                    let _ = out.flush();
                }
            }
        }
    }
    Ok(())
}

fn legacy_csv(args: &LegacyArgs) -> Result<Box<dyn Write>, String> {
    Ok(match &args.csv {
        Some(path) => match File::create(path) {
            Ok(f) => Box::new(BufWriter::new(f)),
            Err(e) => return Err(format!("{path}: {e}")),
        },
        None => Box::new(std::io::stdout()),
    })
}

fn write_legacy_row(out: &mut dyn Write, ch: &ChannelStatus, frontend: &FrontendStatus) {
    let snr = ka9q_radio::control::channel_snr(ch);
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
}

/// Poll-driven replacement for the passive status logger on a unicast status
/// address.  radiod replies to the requester's command socket, so this works
/// alongside other listeners on the same status port.
fn run_legacy_polling(args: &LegacyArgs) -> Result<(), String> {
    let mut client =
        ka9q_radio::control::ControlClient::connect(&args.status, args.iface.as_deref())
            .map_err(|e| format!("{e}"))?;
    let mut out = legacy_csv(args)?;
    let _ = writeln!(
        out,
        "gps_ns,ssrc,freq_mhz,bb_power_db,n0_db,output_db,if_power_db,snr_db"
    );
    let start = Instant::now();
    loop {
        if let Some(d) = args.duration {
            if d > 0.0 && start.elapsed().as_secs_f64() >= d {
                break;
            }
        }
        client.poll_all(0).map_err(|e| format!("{e}"))?;
        // One row per channel per poll: the reply and a periodic beacon may
        // both arrive inside the same window.
        let mut seen = std::collections::HashSet::new();
        for ev in client.wait(Duration::from_millis(800)) {
            let Some(ch) = &ev.channel else { continue };
            if !seen.insert(ch.ssrc) {
                continue;
            }
            write_legacy_row(&mut out, ch, &ev.frontend);
            let _ = out.flush();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequency_option_uses_c_heuristics_and_absolute_value() {
        assert_eq!(parse_freq_arg("147"), Some(147_000_000.0));
        assert_eq!(parse_freq_arg("7125"), Some(7_125_000.0));
        assert_eq!(parse_freq_arg("145m"), Some(145_000_000.0));
        assert_eq!(parse_freq_arg("14074000"), Some(14_074_000.0));
        // C takes the magnitude, so a negative argument is accepted.
        assert_eq!(parse_freq_arg("-14.074m"), Some(14_074_000.0));
        assert_eq!(parse_freq_arg("bogus"), None);
    }
}
