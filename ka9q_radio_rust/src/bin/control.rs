//! `control` — tune and configure radiod channels, and display status.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::exit;
use std::time::Duration;

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::{
    channel_snr, parse_ssrc, section_data_group, select_channel, ControlClient, StatusEvent,
};
use ka9q_radio::modes::make_maddr;
use ka9q_radio::rtp::Encoding;
use ka9q_radio::status::{ChannelStatus, DemodType, FrontendStatus};
use ka9q_radio::util::{format_socket, power2dB};
use ka9q_radio::{Error, Result};

struct Args {
    status: Option<String>,
    config: Option<PathBuf>,
    section: Option<String>,
    section_data: Option<std::net::SocketAddr>,
    ssrc: Option<u32>,
    tag: u64,
    iface: Option<String>,
    watch: bool,
    verbose: bool,
    command: Option<Command>,
}

enum Command {
    List,
    Status,
    Tune(f64),
    Preset(String),
    Demod(DemodType),
    Samprate(u32),
    Filter(f32, f32),
    Shift(f64),
    Squelch(f32, f32),
    SnrSquelch(bool),
    Gain(f32),
    RfGain(f32),
    RfAtten(f32),
    Headroom(f32),
    Agc(bool),
    Pll(bool, bool),
    Encoding(Encoding),
    Channels(u8),
    Ttl(u8),
    Lifetime(i64),
    ResolutionBw(f32),
    BinCount(u32),
    Crossover(f32),
    SpectrumWindow(u32),
    SpectrumAvg(u32),
    SpectrumOverlap(f32),
    Filter2(i32),
    MaxDelay(i32),
    Update(i32),
    Sweep(f64, f64, f64, f64),
    IndependentSideband(bool),
    Delete,
}

fn usage() {
    eprintln!(
        "control {}\n\
         usage: control [options] [config.conf]\n\
         \n\
         options:\n\
           -s, --group NAME      radiod status group (host or multicast address)\n\
           -c, --channel NAME    config section / channel name to select\n\
           --ssrc HEX            target a specific SSRC\n\
           --iface IFACE         network interface\n\
           --list                list channels and exit\n\
           --status              show front-end and channel status\n\
           --watch               keep printing status until interrupted\n\
           --tune FREQ           set frequency (Hz, or 14.074m)\n\
           --mode MODE           set demodulator (linear/fm/wfm/spectrum/idle)\n\
           --preset NAME         load a preset\n\
           --samprate HZ         set output sample rate\n\
           --filter LOW HIGH     set filter edges in Hz\n\
           --shift HZ            set post-demod shift (CW)\n\
           --squelch OPEN CLOSE  set squelch thresholds in dB\n\
           --snr-squelch ON|OFF  enable SNR squelch\n\
           --gain DB             set audio gain\n\
           --rf-gain DB          set front-end RF gain\n\
           --rf-atten DB         set front-end RF attenuation\n\
           --headroom DB         set output headroom (negative dB)\n\
           --agc ON|OFF          enable AGC\n\
           --pll ON|OFF          enable PLL\n\
           --square ON|OFF       square-law PLL\n\
           --encoding NAME       set output encoding\n\
           --channels N          set 1 (mono) or 2 (stereo)\n\
           --ttl N               set multicast TTL\n\
           --rbw HZ              spectrum resolution bandwidth\n\
           --bin-count N         spectrum bin count\n\
           --crossover HZ        spectrum wideband/narrowband crossover\n\
           --window N|name       spectrum window type\n\
           --spectrum-avg N      spectrum FFT averages\n\
           --spectrum-overlap F  spectrum overlap 0..0.95\n\
           --filter2 N           secondary filter blocking factor\n\
           --maxdelay N          output queue maxdelay in blocks\n\
           --update N            status interval in blocks\n\
           --sweep RATE DUR PERIOD START  linear/Doppler sweep\n\
           --isb ON|OFF          independent sideband\n\
           --lifetime BLOCKS     set dynamic channel lifetime\n\
           --delete              delete a dynamic channel (LIFETIME 1)\n\
           --interactive         read commands from stdin\n\
         \n\
         -c SECTION resolves the section preset, then the section's multicast\n\
         data group, then a unique preset substring.  Unknown or ambiguous\n\
         selections fail with the visible channel list; --ssrc bypasses it.\n",
        ka9q_radio::VERSION
    );
}

fn parse_bool_arg(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "1" | "on" | "yes" | "true" | "enable" | "enabled"
    )
}

fn main() {
    let mut args = Args {
        status: None,
        config: None,
        section: None,
        section_data: None,
        ssrc: None,
        tag: 0,
        iface: None,
        watch: false,
        verbose: false,
        command: None,
    };
    let mut interactive = false;
    let mut it = std::env::args().skip(1).peekable();
    while let Some(a) = it.next() {
        let mut need = || -> String {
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
                println!("control {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-s" | "--group" => args.status = Some(need()),
            "-c" | "--channel" => args.section = Some(need()),
            "--ssrc" => {
                let v = need();
                match parse_ssrc(&v) {
                    Some(s) => args.ssrc = Some(s),
                    None => {
                        eprintln!("--ssrc: invalid value {v}");
                        exit(2);
                    }
                }
            }
            "--iface" => args.iface = Some(need()),
            "--tag" => args.tag = need().parse().unwrap_or(0),
            "--list" => args.command = Some(Command::List),
            "--status" => args.command = Some(Command::Status),
            "--watch" => args.watch = true,
            "--tune" => args.command = Some(Command::Tune(parse_tune_freq(&need()))),
            "--mode" => {
                let v = need();
                args.command = Some(Command::Demod(
                    DemodType::from_name(&v).unwrap_or(DemodType::Linear),
                ));
            }
            "--preset" => args.command = Some(Command::Preset(need())),
            "--samprate" => args.command = Some(Command::Samprate(parse_freq(&need()) as u32)),
            "--filter" => {
                let l = parse_freq(&need()) as f32;
                let h = parse_freq(&need()) as f32;
                args.command = Some(Command::Filter(l, h));
            }
            "--shift" => args.command = Some(Command::Shift(parse_freq(&need()))),
            "--squelch" => {
                let o = need().parse().unwrap_or(8.0);
                let c = need().parse().unwrap_or(7.0);
                args.command = Some(Command::Squelch(o, c));
            }
            "--snr-squelch" => args.command = Some(Command::SnrSquelch(parse_bool_arg(&need()))),
            "--gain" => args.command = Some(Command::Gain(need().parse().unwrap_or(0.0))),
            "--rf-gain" => args.command = Some(Command::RfGain(need().parse().unwrap_or(0.0))),
            "--rf-atten" => args.command = Some(Command::RfAtten(need().parse().unwrap_or(0.0))),
            "--headroom" => args.command = Some(Command::Headroom(need().parse().unwrap_or(-15.0))),
            "--agc" => args.command = Some(Command::Agc(parse_bool_arg(&need()))),
            "--pll" => args.command = Some(Command::Pll(parse_bool_arg(&need()), false)),
            "--square" => args.command = Some(Command::Pll(true, parse_bool_arg(&need()))),
            "--encoding" => {
                let v = need();
                args.command = Some(Command::Encoding(
                    Encoding::parse(&v).unwrap_or(Encoding::S16Be),
                ));
            }
            "--channels" => args.command = Some(Command::Channels(need().parse().unwrap_or(1))),
            "--ttl" => args.command = Some(Command::Ttl(need().parse().unwrap_or(0))),
            "--rbw" | "--resolution-bw" => {
                args.command = Some(Command::ResolutionBw(parse_freq(&need()) as f32))
            }
            "--bin-count" => args.command = Some(Command::BinCount(need().parse().unwrap_or(1))),
            "--crossover" => args.command = Some(Command::Crossover(parse_freq(&need()) as f32)),
            "--window" => {
                let v = need();
                let n =
                    v.parse::<u32>()
                        .unwrap_or_else(|_| match v.to_ascii_lowercase().as_str() {
                            "kaiser" => 0,
                            "rect" | "rectangular" => 1,
                            "blackman" => 2,
                            "exact-blackman" => 3,
                            "gaussian" => 4,
                            "hann" | "hanning" => 5,
                            "hamming" => 6,
                            "blackman-harris" => 7,
                            _ => 0,
                        });
                args.command = Some(Command::SpectrumWindow(n))
            }
            "--spectrum-avg" => {
                args.command = Some(Command::SpectrumAvg(need().parse().unwrap_or(1)))
            }
            "--spectrum-overlap" => {
                args.command = Some(Command::SpectrumOverlap(need().parse().unwrap_or(0.0)))
            }
            "--filter2" => args.command = Some(Command::Filter2(need().parse().unwrap_or(0))),
            "--maxdelay" => args.command = Some(Command::MaxDelay(need().parse().unwrap_or(0))),
            "--update" => args.command = Some(Command::Update(need().parse().unwrap_or(0))),
            "--sweep" => {
                args.command = Some(Command::Sweep(
                    need().parse().unwrap_or(0.0),
                    need().parse().unwrap_or(0.0),
                    need().parse().unwrap_or(0.0),
                    need().parse().unwrap_or(0.0),
                ))
            }
            "--isb" => args.command = Some(Command::IndependentSideband(parse_bool_arg(&need()))),
            "--lifetime" => args.command = Some(Command::Lifetime(need().parse().unwrap_or(0))),
            "--delete" => args.command = Some(Command::Delete),
            "--interactive" => interactive = true,
            "-v" => args.verbose = true,
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                usage();
                exit(2);
            }
            _ => {
                if args.config.is_some() {
                    eprintln!("only one config file may be given");
                    exit(2);
                }
                args.config = Some(PathBuf::from(a));
            }
        }
    }

    // Resolve the status group: explicit -s, else config [global] status.
    let mut status = args.status.clone();
    let mut config_channel = None;
    if let Some(path) = &args.config {
        match Dictionary::load(path) {
            Ok(d) => {
                if status.is_none() {
                    status = Some(d.get_string("global", "status", "radiod.local").to_string());
                }
                if let Some(sec) = &args.section {
                    config_channel = Some(sec.clone());
                    // Map the config section onto the multicast group its
                    // channels publish on; status beacons do not carry the
                    // section name itself.
                    args.section_data = section_data_group(&d, sec);
                }
            }
            Err(e) => eprintln!("warning: {}: {e}", path.display()),
        }
    }
    let status = status.unwrap_or_else(|| "radiod.local".to_string());
    let mut client = match ControlClient::connect(&status, args.iface.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("control: {e}");
            exit(1);
        }
    };
    client.verbose = if args.verbose { 1 } else { 0 };
    if args.command.is_none() && !interactive && !args.watch {
        args.command = Some(Command::Status);
    }

    let result = run(&mut client, &args, config_channel, interactive);
    match result {
        Ok(()) => {}
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::Interrupted => {}
        Err(e) => {
            eprintln!("control: {e}");
            exit(1);
        }
    }
}

fn parse_freq(s: &str) -> f64 {
    ka9q_radio::config::parse_number(s).unwrap_or_else(|| s.parse().unwrap_or(0.0))
}

/// Carrier-frequency arguments use C `parse_frequency(s, true)`, so `147`
/// means 147 MHz.  Rates, filter edges, shifts and bandwidths keep the plain
/// parser ([`parse_freq`]) because they are not radio frequencies.
fn parse_tune_freq(s: &str) -> f64 {
    ka9q_radio::config::parse_frequency(s, true).unwrap_or_else(|| parse_freq(s))
}

/// Poll all channels and try to resolve the requested one.
///
/// With `-c SECTION`, an unresolved or ambiguous section is a hard error.
/// Without a section a single visible channel is used; with several the
/// caller decides (interactive mode starts unselected, commands error out).
fn discover_channel(client: &mut ControlClient, args: &Args) -> Result<Option<u32>> {
    if let Some(s) = args.ssrc {
        return Ok(Some(s));
    }
    client.poll_frontend()?;
    client.poll_all(args.tag)?;
    let _ = client.wait(Duration::from_millis(800));
    match select_channel(&client.channels, args.section.as_deref(), args.section_data) {
        Ok(ssrc) => Ok(Some(ssrc)),
        Err(e) if args.section.is_some() => Err(Error::Other(e)),
        Err(_) => Ok(None),
    }
}

/// Like [`discover_channel`] but a command always needs a channel: when no
/// unique channel can be picked, return the resolver's candidate list.
fn require_channel(client: &mut ControlClient, args: &Args) -> Result<u32> {
    if let Some(s) = args.ssrc {
        return Ok(s);
    }
    if let Some(ssrc) = discover_channel(client, args)? {
        return Ok(ssrc);
    }
    select_channel(&client.channels, args.section.as_deref(), args.section_data)
        .map_err(Error::Other)
}

fn print_frontend(f: &FrontendStatus) {
    println!(
        "[frontend] {} {:.6} MHz fs {:.0} Hz {} bits {} filter {} ",
        f.description,
        f.frequency / 1e6,
        f.samprate,
        if f.isreal { "real" } else { "complex" },
        f.bitspersample,
        format_socket(
            &f.metadata_dest
                .unwrap_or_else(|| "0.0.0.0:0".parse().unwrap())
        ),
    );
}

fn print_channel(c: &ChannelStatus) {
    println!(
        "{:08x} {:<20} {:>11.6} MHz {:<8} bw {:>8.1}..{:<8.1} out {:>6} Hz {:<4} {}",
        c.ssrc,
        if c.preset.is_empty() {
            "-"
        } else {
            c.preset.as_str()
        },
        c.tune_freq / 1e6,
        c.demod_type.name(),
        c.filter_low,
        c.filter_high,
        c.output_samprate,
        c.output_encoding.name(),
        format_socket(
            &c.output_dest
                .unwrap_or_else(|| "0.0.0.0:0".parse().unwrap())
        )
    );
    let snr = channel_snr(c);
    println!(
        "        bb {:.1} dB  n0 {:.1} dB  snr {:.1} dB  foff {:.1} Hz  out {:.1} dB  pkts {}",
        power2dB(c.bb_power),
        power2dB(c.n0),
        snr,
        c.foffset,
        power2dB(c.output_level),
        c.data_packets
    );
    if let Some(rds) = &c.rds {
        if rds.is_reportable() {
            print!(
                "        RDS PI {:04X}  PTY {} ({})",
                rds.pi,
                rds.pty,
                rds.pty_name()
            );
            if !rds.ps.is_empty() {
                print!("  PS \"{}\"", rds.ps);
            }
            if !rds.rt.is_empty() {
                print!("  RT \"{}\"", rds.rt);
            }
            if !rds.af.is_empty() {
                let af: Vec<String> = rds
                    .af
                    .iter()
                    .map(|khz| format!("{:.1}", *khz as f64 / 1000.0))
                    .collect();
                print!("  AF {}", af.join(","));
            }
            println!(
                "  {}{}",
                if rds.tp { "TP " } else { "" },
                if rds.synced { "synced" } else { "unsynced" }
            );
        }
    }
}

fn run(
    client: &mut ControlClient,
    args: &Args,
    config_channel: Option<String>,
    interactive: bool,
) -> Result<()> {
    if matches!(args.command, Some(Command::List)) {
        client.poll_frontend()?;
        client.poll_all(args.tag)?;
        let _ = client.wait(Duration::from_millis(800));
        print_frontend(&client.frontend);
        for c in client.channels.values() {
            print_channel(c);
        }
        return Ok(());
    }

    let needs_channel = matches!(
        args.command,
        Some(ref cmd) if !matches!(cmd, Command::Status | Command::List)
    );
    let ssrc = if needs_channel {
        // `-c SECTION` was already resolved against the config in main();
        // keep it in sync with the section name that may have come from the
        // command line only.
        let a = Args {
            status: None,
            config: None,
            section: config_channel.or_else(|| args.section.clone()),
            section_data: args.section_data,
            ssrc: args.ssrc,
            tag: args.tag,
            iface: None,
            watch: false,
            verbose: false,
            command: None,
        };
        Some(require_channel(client, &a)?)
    } else {
        // Watch-only and interactive modes start without a channel; the
        // interactive loop discovers one on demand.
        args.ssrc
    };

    if let Some(cmd) = &args.command {
        match cmd {
            Command::Status => {
                client.poll_frontend()?;
                client.poll_all(args.tag)?;
                let _ = client.wait(Duration::from_millis(800));
                print_frontend(&client.frontend);
                for c in client.channels.values() {
                    print_channel(c);
                }
                return Ok(());
            }
            Command::List => {}
            _ => {
                // `require_channel` above already produced a candidate list
                // when nothing unambiguous could be selected.
                let Some(ssrc) = ssrc else {
                    return Err(Error::Other("no channel selected".into()));
                };
                match cmd {
                    Command::Tune(f) => client.tune(ssrc, *f)?,
                    Command::Preset(p) => client.set_preset(ssrc, p)?,
                    Command::Demod(d) => client.set_demod(ssrc, *d)?,
                    Command::Samprate(s) => client.set_samprate(ssrc, *s)?,
                    Command::Filter(l, h) => client.set_filter(ssrc, *l, *h, None)?,
                    Command::Shift(s) => client.set_shift(ssrc, *s)?,
                    Command::Squelch(o, c) => client.set_squelch(ssrc, *o, *c)?,
                    Command::SnrSquelch(on) => client.set_snr_squelch(ssrc, *on)?,
                    Command::Gain(g) => client.set_gain(ssrc, *g)?,
                    Command::RfGain(g) => client.set_rf_gain(ssrc, *g)?,
                    Command::RfAtten(a) => client.set_rf_attenuation(ssrc, *a)?,
                    Command::Headroom(h) => client.set_headroom(ssrc, *h)?,
                    Command::Agc(on) => client.set_agc(ssrc, *on)?,
                    Command::Pll(on, sq) => client.set_pll(ssrc, *on, *sq)?,
                    Command::Encoding(e) => client.set_encoding(ssrc, *e)?,
                    Command::Channels(n) => client.set_channels(ssrc, *n)?,
                    Command::Ttl(t) => client.set_ttl(ssrc, *t)?,
                    Command::Lifetime(l) => client.set_lifetime(ssrc, *l)?,
                    Command::ResolutionBw(v) => client.set_resolution_bw(ssrc, *v)?,
                    Command::BinCount(v) => client.set_bin_count(ssrc, *v)?,
                    Command::Crossover(v) => client.set_crossover(ssrc, *v)?,
                    Command::SpectrumWindow(v) => client.set_spectrum_window(ssrc, *v)?,
                    Command::SpectrumAvg(v) => client.set_spectrum_avg(ssrc, *v)?,
                    Command::SpectrumOverlap(v) => client.set_spectrum_overlap(ssrc, *v)?,
                    Command::Filter2(v) => client.set_filter2(ssrc, *v)?,
                    Command::MaxDelay(v) => client.set_maxdelay(ssrc, *v)?,
                    Command::Update(v) => client.set_update(ssrc, *v)?,
                    Command::Sweep(r, d, p, s) => {
                        client.set_sweep(ssrc, Some(*r), Some(*d), Some(*p), Some(*s))?
                    }
                    Command::IndependentSideband(v) => client.set_independent_sideband(ssrc, *v)?,
                    Command::Delete => client.delete_channel(ssrc)?,
                    _ => {}
                }
                client.poll(ssrc, args.tag)?;
                let _ = client.wait(Duration::from_millis(600));
                if let Some(c) = client.channels.get(&ssrc) {
                    print_channel(c);
                }
                return Ok(());
            }
        }
    }

    if args.watch {
        client.poll_frontend()?;
        client.poll_all(args.tag)?;
        loop {
            for ev in client.wait(Duration::from_millis(1000)) {
                print_event(&ev, args.verbose);
            }
            client.poll_frontend()?;
            client.poll_all(args.tag)?;
        }
    }

    if interactive {
        return interactive_loop(client, ssrc, args);
    }
    Ok(())
}

fn print_event(ev: &StatusEvent, verbose: bool) {
    if let Some(c) = &ev.channel {
        print_channel(c);
    } else if verbose {
        print_frontend(&ev.frontend);
    }
}

fn interactive_loop(client: &mut ControlClient, mut ssrc: Option<u32>, args: &Args) -> Result<()> {
    let stdin = io::stdin();
    if ssrc.is_none() {
        ssrc = discover_channel(client, args)?;
    }
    println!(
        "ka9q-radio control {} — channel {}; type 'help' for commands",
        ka9q_radio::VERSION,
        ssrc.map(|s| format!("{s:08x}"))
            .unwrap_or_else(|| "none".into())
    );
    let mut line = String::new();
    loop {
        print!("control> ");
        io::stdout().flush().ok();
        line.clear();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let Some(id) = ssrc else {
            eprintln!("no channel selected; use 'select HEX' or --ssrc");
            continue;
        };
        match parts[0] {
            "quit" | "exit" | "q" => break,
            "help" | "?" => {
                println!(
                    "tune FREQ | mode MODE | preset NAME | samprate HZ | filter LOW HIGH\n\
                     shift HZ | squelch OPEN CLOSE | gain DB | headroom DB | agc ON/OFF\n\
                     pll ON/OFF | status | list | select HEX | quit"
                );
            }
            "select" => {
                if let Some(v) = parts.get(1) {
                    ssrc = u32::from_str_radix(v.trim_start_matches("0x"), 16).ok();
                }
            }
            "status" => {
                client.poll(id, 0)?;
                let _ = client.wait(Duration::from_millis(500));
                if let Some(c) = client.channels.get(&id) {
                    print_channel(c);
                }
            }
            "list" => {
                client.poll_all(0)?;
                let _ = client.wait(Duration::from_millis(500));
                for c in client.channels.values() {
                    print_channel(c);
                }
            }
            "tune" => {
                if let Some(v) = parts.get(1) {
                    client.tune(id, parse_tune_freq(v))?;
                }
            }
            "mode" => {
                if let Some(v) = parts.get(1) {
                    if let Some(d) = DemodType::from_name(v) {
                        client.set_demod(id, d)?;
                    }
                }
            }
            "preset" => {
                if let Some(v) = parts.get(1) {
                    client.set_preset(id, v)?;
                }
            }
            "samprate" => {
                if let Some(v) = parts.get(1) {
                    client.set_samprate(id, parse_freq(v) as u32)?;
                }
            }
            "filter" => {
                if parts.len() >= 3 {
                    client.set_filter(
                        id,
                        parse_freq(parts[1]) as f32,
                        parse_freq(parts[2]) as f32,
                        None,
                    )?;
                }
            }
            "shift" => {
                if let Some(v) = parts.get(1) {
                    client.set_shift(id, parse_freq(v))?;
                }
            }
            "squelch" => {
                if parts.len() >= 3 {
                    let o = parts[1].parse().unwrap_or(8.0);
                    let c = parts[2].parse().unwrap_or(7.0);
                    client.set_squelch(id, o, c)?;
                }
            }
            "gain" => {
                if let Some(v) = parts.get(1) {
                    client.set_gain(id, v.parse().unwrap_or(0.0))?;
                }
            }
            "rfgain" => {
                if let Some(v) = parts.get(1) {
                    client.set_rf_gain(id, v.parse().unwrap_or(0.0))?;
                }
            }
            "rfatten" | "rf-atten" => {
                if let Some(v) = parts.get(1) {
                    client.set_rf_attenuation(id, v.parse().unwrap_or(0.0))?;
                }
            }
            "headroom" => {
                if let Some(v) = parts.get(1) {
                    client.set_headroom(id, v.parse().unwrap_or(-15.0))?;
                }
            }
            "agc" => {
                if let Some(v) = parts.get(1) {
                    client.set_agc(id, parse_bool_arg(v))?;
                }
            }
            "pll" => {
                if let Some(v) = parts.get(1) {
                    client.set_pll(id, parse_bool_arg(v), false)?;
                }
            }
            "rbw" => {
                if let Some(v) = parts.get(1) {
                    client.set_resolution_bw(id, parse_freq(v) as f32)?;
                }
            }
            "bins" => {
                if let Some(v) = parts.get(1) {
                    client.set_bin_count(id, v.parse().unwrap_or(1))?;
                }
            }
            "crossover" => {
                if let Some(v) = parts.get(1) {
                    client.set_crossover(id, parse_freq(v) as f32)?;
                }
            }
            "window" => {
                if let Some(v) = parts.get(1) {
                    client.set_spectrum_window(id, v.parse().unwrap_or(0))?;
                }
            }
            "avg" => {
                if let Some(v) = parts.get(1) {
                    client.set_spectrum_avg(id, v.parse().unwrap_or(1))?;
                }
            }
            "overlap" => {
                if let Some(v) = parts.get(1) {
                    client.set_spectrum_overlap(id, v.parse().unwrap_or(0.0))?;
                }
            }
            other => eprintln!("unknown command {other}"),
        }
    }
    Ok(())
}

/// Unused helper retained for scripts that compute a group name.
pub fn status_group(name: &str) -> std::net::Ipv4Addr {
    std::net::Ipv4Addr::from(make_maddr(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tune_arguments_use_frequency_heuristics() {
        assert_eq!(parse_tune_freq("147"), 147_000_000.0);
        assert_eq!(parse_tune_freq("7125"), 7_125_000.0);
        assert_eq!(parse_tune_freq("147m435"), 147_435_000.0);
        assert_eq!(parse_tune_freq("14074000"), 14_074_000.0);
        // Non-tune arguments stay plain: 7125 Hz, not 7.125 MHz.
        assert_eq!(parse_freq("7125"), 7125.0);
        assert_eq!(parse_freq("2400"), 2400.0);
    }
}
