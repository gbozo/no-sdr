//! `pcmrecord` — record RTP PCM/Opus streams to WAV, raw or Ogg Opus files.
//!
//! Opus streams can be muxed losslessly into Ogg Opus (`--ogg`) using the
//! exact RTP payloads; otherwise they are decoded to 16-bit PCM.  PCM streams
//! are written as 16-bit WAV, or headerless S16LE with `--raw`.  Recording
//! files use the C pcmrecord naming convention (SSRC, UTC timestamp, optional
//! K1JT mode, optional `ssrc/year/month/day` subdirectories), support
//! duration/size segmentation, per-SSRC sessions, idle timeouts and an
//! SDR Console `auxi` chunk carrying the center frequency and start/stop
//! times.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{exit, Child, Command, Stdio};
use std::time::Instant;

use ka9q_radio::audio::WavWriter;
use ka9q_radio::config::Dictionary;
use ka9q_radio::control::parse_ssrc;
use ka9q_radio::netaudio::{gap_silence, AudioPacket, AudioStream};
use ka9q_radio::oggopus::{opus_packet_samples, OggOpusOptions, OggOpusWriter};
use ka9q_radio::rtp::Encoding;
use ka9q_radio::util::{f32_to_i16_sat, format_socket, unix_time_ns};

struct Options {
    data: Option<String>,
    section: Option<String>,
    status_group: Option<String>,
    iface: Option<String>,
    rate: u32,
    channels: u8,
    directory: PathBuf,
    output: Option<PathBuf>,
    to_stdout: bool,
    exec: Option<String>,
    duration: Option<f64>,
    max_packets: Option<u64>,
    center_override: Option<i64>,
    ssrc_filter: Option<u32>,
    source_ip: Option<IpAddr>,
    raw: bool,
    ogg: bool,
    subdirs: bool,
    jt: bool,
    prefix_source: bool,
    length: Option<f64>,
    max_size: Option<u64>,
    min_file_time: f64,
    timeout: f64,
    reacquire: bool,
    pad: bool,
    reset: bool,
    flush: bool,
    verbose: u8,
}

fn usage() {
    eprintln!(
        "pcmrecord {}\n\
         usage: pcmrecord [options] [config.conf]\n\
           -d, --data GROUP      audio multicast group\n\
           -c, --channel NAME    config section providing data=\n\
           -s, --status NAME     status group for channel metadata\n\
           -S, --ssrc SSRC       record only this SSRC\n\
           -O, --source NAME     only accept data from this source\n\
           --iface IFACE         network interface\n\
           --rate HZ             fallback sample rate (default 24000)\n\
           --channels N          fallback channels (default 1)\n\
           --center HZ           override auxi center frequency\n\
           --directory DIR       recordings directory (default .)\n\
           -o, --output FILE     exact output file (single stream)\n\
           --stdout, --catmode   raw S16LE to stdout\n\
           -e, --exec CMD        pipe raw S16LE to a command\n\
           -r, --raw             write headerless S16LE instead of WAV\n\
           --ogg                 write Ogg Opus for Opus streams (WAV otherwise)\n\
           -L, --length SEC      segment files by duration\n\
           -x, --max-length SEC  synonym for --length\n\
           --max-size BYTES      segment files by data size\n\
           -m, --minfiletime SEC delete files shorter than this (default 0.2)\n\
           -t, --timeout SEC     close idle sessions (default 20)\n\
           -j, --jt              K1JT-style file names\n\
           -p, --prefix-source   prefix file names with source ip:port\n\
           --subdirs             use SSRC/year/month/day subdirectories\n\
           -4, -8, -w            FT4/FT8/WSPR presets (--jt + length)\n\
           -P, --pad             accepted for C compatibility\n\
           -R, --reset           accepted for C compatibility\n\
           -f, --flush           flush output frequently\n\
           --reacquire           accepted for C compatibility\n\
           --duration SEC        stop after SEC\n\
           --count N             stop after N data packets\n\
           -v, --verbose         diagnostics\n",
        ka9q_radio::VERSION
    );
}

fn take_arg(it: &mut std::iter::Skip<std::env::Args>, label: &str) -> String {
    it.next().unwrap_or_else(|| {
        eprintln!("{label}: missing argument");
        exit(2)
    })
}

fn take_number(it: &mut std::iter::Skip<std::env::Args>, label: &str) -> f64 {
    let v = take_arg(it, label);
    ka9q_radio::config::parse_number(&v)
        .or_else(|| v.parse().ok())
        .unwrap_or(0.0)
}

/// UTC fields used for file naming and the auxi chunk.
#[derive(Clone, Copy)]
struct Utc {
    year: i32,
    mon: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
    tenths: u32,
}

fn utc_parts(unix_ns: i64, round_seconds: bool) -> Option<Utc> {
    let ns = if round_seconds {
        unix_ns.saturating_add(500_000_000)
    } else {
        unix_ns
    };
    let secs = ns.div_euclid(1_000_000_000);
    let tenths = ((unix_ns.rem_euclid(1_000_000_000) / 100_000_000) % 10) as u32;
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::gmtime_r(&t as *const libc::time_t, &mut tm) }.is_null() {
        return None;
    }
    Some(Utc {
        year: tm.tm_year + 1900,
        mon: (tm.tm_mon + 1).max(1) as u32,
        day: tm.tm_mday.max(1) as u32,
        hour: tm.tm_hour.max(0) as u32,
        min: tm.tm_min.max(0) as u32,
        sec: tm.tm_sec.max(0) as u32,
        tenths,
    })
}

fn main() {
    let mut opts = Options {
        data: None,
        section: None,
        status_group: None,
        iface: None,
        rate: 24_000,
        channels: 1,
        directory: PathBuf::from("."),
        output: None,
        to_stdout: false,
        exec: None,
        duration: None,
        max_packets: None,
        center_override: None,
        ssrc_filter: None,
        source_ip: None,
        raw: false,
        ogg: false,
        subdirs: false,
        jt: false,
        prefix_source: false,
        length: None,
        max_size: None,
        min_file_time: 0.2,
        timeout: 20.0,
        reacquire: false,
        pad: false,
        reset: false,
        flush: false,
        verbose: 0,
    };
    let mut config = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                usage();
                exit(0);
            }
            "-V" | "--version" => {
                println!("pcmrecord {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-d" | "--data" => opts.data = Some(take_arg(&mut it, &a)),
            "-c" | "--channel" => opts.section = Some(take_arg(&mut it, &a)),
            "-s" | "--status" => opts.status_group = Some(take_arg(&mut it, &a)),
            "-S" | "--ssrc" => {
                let v = take_arg(&mut it, &a);
                match parse_ssrc(&v) {
                    Some(s) => opts.ssrc_filter = Some(s),
                    None => {
                        eprintln!("pcmrecord: invalid SSRC {v}");
                        exit(2);
                    }
                }
            }
            "-o" | "--output" => opts.output = Some(PathBuf::from(take_arg(&mut it, &a))),
            "-O" | "--source" => {
                let v = take_arg(&mut it, &a);
                opts.source_ip = resolve_source(&v);
            }
            "--iface" => opts.iface = Some(take_arg(&mut it, &a)),
            "--rate" => opts.rate = take_arg(&mut it, &a).parse().unwrap_or(opts.rate),
            "--channels" => opts.channels = take_arg(&mut it, &a).parse().unwrap_or(opts.channels),
            "--center" => opts.center_override = Some(take_number(&mut it, &a).round() as i64),
            "--directory" => opts.directory = PathBuf::from(take_arg(&mut it, &a)),
            "--stdout" | "--catmode" => opts.to_stdout = true,
            "-e" | "--exec" => opts.exec = Some(take_arg(&mut it, &a)),
            "-r" | "--raw" => opts.raw = true,
            "--ogg" | "--ogg-opus" => opts.ogg = true,
            "-L" | "--length" | "-x" | "--max-length" => {
                let v = take_number(&mut it, &a).abs();
                if v > 0.0 {
                    opts.length = Some(v);
                }
            }
            "--max-size" => {
                opts.max_size = take_arg(&mut it, &a).parse::<u64>().ok().filter(|v| *v > 0);
            }
            "-m" | "--minfiletime" | "--mintime" => {
                opts.min_file_time = take_number(&mut it, &a).abs()
            }
            "-t" | "--timeout" => opts.timeout = take_number(&mut it, &a).abs(),
            "-j" | "--jt" => opts.jt = true,
            "-p" | "--prefix-source" => opts.prefix_source = true,
            "--subdirs" => opts.subdirs = true,
            "-4" => {
                opts.jt = true;
                opts.length = Some(7.5);
                opts.pad = true;
                opts.reset = true;
            }
            "-8" => {
                opts.jt = true;
                opts.length = Some(15.0);
                opts.pad = true;
                opts.reset = true;
            }
            "-w" => {
                opts.jt = true;
                opts.length = Some(120.0);
                opts.pad = true;
                opts.reset = true;
            }
            "-P" | "--pad" => opts.pad = true,
            "-R" | "--reset" => opts.reset = true,
            "-f" | "--flush" => opts.flush = true,
            "--reacquire" => opts.reacquire = true,
            "--duration" => opts.duration = Some(take_number(&mut it, &a).abs()),
            "--count" => opts.max_packets = take_arg(&mut it, &a).parse().ok(),
            "-v" | "--verbose" => opts.verbose += 1,
            "-l" | "--locale" => {
                let _ = take_arg(&mut it, &a);
            }
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                usage();
                exit(2);
            }
            _ => {
                if a.ends_with(".conf") || a.ends_with(".ini") {
                    config = Some(PathBuf::from(a));
                } else {
                    opts.data = Some(a);
                }
            }
        }
    }
    // `--source` was parsed above; no second pass is needed.
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if opts.data.is_none() {
                let sec = opts.section.clone().unwrap_or_else(|| "default".into());
                opts.data = d
                    .get(&sec, "data")
                    .map(str::to_string)
                    .or_else(|| d.get("global", "data").map(str::to_string));
            }
            if opts.status_group.is_none() {
                opts.status_group =
                    Some(d.get_string("global", "status", "radiod.local").to_string());
            }
        }
    }
    if opts.jt && opts.subdirs {
        eprintln!("pcmrecord: --jt supersedes --subdirs");
        opts.subdirs = false;
    }
    if opts.ogg && opts.raw {
        eprintln!("pcmrecord: --ogg and --raw are mutually exclusive");
        exit(2);
    }
    if opts.ogg && (opts.to_stdout || opts.exec.is_some()) {
        eprintln!("pcmrecord: --ogg cannot be used with --stdout or --exec");
        exit(2);
    }
    let Some(spec) = opts.data.clone() else {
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
    let status_dest = opts.status_group.as_deref().and_then(|s| {
        match ka9q_radio::multicast::parse_dest(s, ka9q_radio::DEFAULT_STAT_PORT) {
            Ok(d) => Some(d),
            Err(e) => {
                eprintln!("pcmrecord: status group {s}: {e}");
                None
            }
        }
    });
    if let Err(e) = std::fs::create_dir_all(&opts.directory) {
        eprintln!("pcmrecord: {}: {e}", opts.directory.display());
        exit(1);
    }
    let mut stream = match AudioStream::join_with_status_source(
        dest,
        status_dest,
        opts.source_ip,
        opts.iface.as_deref(),
        opts.rate,
        opts.channels,
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("pcmrecord: {e}");
            exit(1);
        }
    };
    let start = Instant::now();
    let mut packets = 0u64;
    if opts.ogg {
        // Exact RTP payloads are needed for the Ogg muxer; non-Opus streams
        // are still decoded by AudioStream so the WAV fallback is unchanged.
        stream.set_raw_payload(true);
    }
    if opts.to_stdout || opts.exec.is_some() {
        run_cat(&mut stream, &opts, start, &mut packets);
    } else {
        run_files(&mut stream, &opts, start, &mut packets);
    }
    eprintln!("pcmrecord: {packets} packets");
}

fn resolve_source(s: &str) -> Option<IpAddr> {
    if let Ok(sa) = ka9q_radio::multicast::parse_dest(s, 0) {
        return Some(sa.ip());
    }
    s.parse().ok()
}

// ---------------------------------------------------------------------------
// File sessions
// ---------------------------------------------------------------------------

struct Session {
    ssrc: u32,
    rate: u32,
    channels: u8,
    encoding: Encoding,
    center_hz: i64,
    freq_hz: f64,
    demod: String,
    description: String,
    source: SocketAddr,
    sink: Option<FileSink>,
    path: PathBuf,
    start_ns: i64,
    segment: u32,
    seg_frames: u64,
    last_active: Instant,
}

impl Session {
    fn new(
        pkt: &AudioPacket,
        opts: &Options,
        status: Option<&ka9q_radio::status::ChannelStatus>,
    ) -> Self {
        let freq_hz = status.map(|s| s.tune_freq).unwrap_or(0.0);
        let demod = status
            .map(|s| s.demod_type.name().to_string())
            .unwrap_or_else(|| "unknown".into());
        let center_hz = opts
            .center_override
            .unwrap_or_else(|| freq_hz.round() as i64);
        Self {
            ssrc: pkt.ssrc,
            rate: pkt.rate.max(1),
            channels: pkt.channels.max(1),
            encoding: pkt.encoding,
            center_hz,
            freq_hz,
            demod,
            description: String::new(),
            source: pkt.source,
            sink: None,
            path: PathBuf::new(),
            start_ns: unix_time_ns() as i64,
            segment: 0,
            seg_frames: 0,
            last_active: Instant::now(),
        }
    }

    fn is_opus(&self) -> bool {
        matches!(self.encoding, Encoding::Opus | Encoding::OpusVoip)
    }

    fn open(&mut self, opts: &Options) -> io::Result<()> {
        let ext = if opts.raw {
            "raw"
        } else if opts.ogg && self.is_opus() {
            "opus"
        } else {
            "wav"
        };
        let path = build_path(
            opts,
            self.ssrc,
            self.start_ns,
            self.freq_hz,
            &self.demod,
            self.source,
            self.segment,
            ext,
        );
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let sink = if opts.raw {
            FileSink::Raw {
                file: File::create(&path)?,
                bytes: 0,
            }
        } else if opts.ogg && self.is_opus() {
            let mut options =
                OggOpusOptions::new(ogg_serial(self.ssrc, self.segment), self.channels);
            options
                .comments
                .push(format!("KA9Q_SSRC={:08x}", self.ssrc));
            if self.center_hz > 0 {
                options
                    .comments
                    .push(format!("KA9Q_CENTER_HZ={}", self.center_hz));
            }
            if !self.demod.is_empty() {
                options.comments.push(format!("KA9Q_DEMOD={}", self.demod));
            }
            FileSink::Ogg {
                writer: OggOpusWriter::new(File::create(&path)?, options)?,
            }
        } else {
            FileSink::Wav(WavWriter::create_with_auxi_at(
                &path,
                self.channels as u16,
                self.rate,
                self.center_hz,
                self.start_ns,
            )?)
        };
        if opts.verbose > 0 {
            eprintln!(
                "pcmrecord: writing {} ({} ssrc {:08x} {:.6} MHz {})",
                path.display(),
                self.description,
                self.ssrc,
                self.freq_hz / 1e6,
                self.demod
            );
        } else {
            eprintln!("pcmrecord: writing {}", path.display());
        }
        self.path = path;
        self.sink = Some(sink);
        Ok(())
    }

    fn write(&mut self, pkt: &AudioPacket, opts: &Options) -> io::Result<()> {
        if self.sink.is_none() {
            self.open(opts)?;
        }
        let ogg = matches!(self.sink, Some(FileSink::Ogg { .. }));
        let packet_opus = matches!(pkt.encoding, Encoding::Opus | Encoding::OpusVoip);
        if opts.ogg && packet_opus != self.is_opus() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "stream encoding changed during recording",
            ));
        }
        if ogg {
            // The RTP payload is a complete Opus packet.  RTP timestamp gaps
            // cannot be represented without re-encoding silence, so a gap is
            // simply absent from the Ogg timeline.
            if let Some(spp) = opus_packet_samples(&pkt.payload) {
                if let Some(sink) = &mut self.sink {
                    sink.write_opus(&pkt.payload, spp)?;
                }
                self.seg_frames += spp as u64;
            }
        } else {
            let channels = self.channels.max(1) as usize;
            let rate = self.rate.max(1);
            if pkt.gap_samples > 0 {
                let silence = gap_silence(pkt.gap_samples, self.channels, rate);
                if let Some(sink) = &mut self.sink {
                    sink.write_f32(&silence)?;
                }
                self.seg_frames += (silence.len() / channels) as u64;
            }
            if let Some(sink) = &mut self.sink {
                sink.write_f32(&pkt.samples)?;
            }
            self.seg_frames += (pkt.samples.len() / channels) as u64;
        }
        self.last_active = Instant::now();
        if let Some(center) = opts.center_override {
            self.set_center(center);
        }
        let rate = self.rate.max(1);
        let max_frames = opts
            .length
            .map(|sec| (sec * rate as f64).round() as u64)
            .filter(|v| *v > 0);
        let too_long = max_frames.map_or(false, |m| self.seg_frames >= m);
        let too_big = opts.max_size.map_or(false, |m| {
            self.sink.as_ref().map_or(0, |s| s.data_bytes()) >= m
        });
        if too_long || too_big {
            self.rotate(opts)?;
        }
        Ok(())
    }

    fn rotate(&mut self, opts: &Options) -> io::Result<()> {
        self.close_segment(false, opts)?;
        self.segment = self.segment.wrapping_add(1);
        self.start_ns = unix_time_ns() as i64;
        self.seg_frames = 0;
        self.open(opts)
    }

    fn close_segment(&mut self, delete_short: bool, opts: &Options) -> io::Result<()> {
        let Some(sink) = self.sink.take() else {
            return Ok(());
        };
        let path = self.path.clone();
        sink.finish()?;
        let min_frames = (opts.min_file_time.max(0.0) * self.rate as f64).round() as u64;
        if delete_short && min_frames > 0 && self.seg_frames < min_frames {
            let _ = std::fs::remove_file(&path);
            if opts.verbose > 0 {
                eprintln!("pcmrecord: deleting short file {}", path.display());
            }
        }
        self.seg_frames = 0;
        Ok(())
    }

    fn set_center(&mut self, center: i64) {
        if center != self.center_hz && center > 0 {
            self.center_hz = center;
            if let Some(sink) = &mut self.sink {
                let _ = sink.set_center(center);
            }
        }
    }
}

fn run_files(stream: &mut AudioStream, opts: &Options, start: Instant, packets: &mut u64) {
    let mut sessions: HashMap<u32, Session> = HashMap::new();
    let mut latched: Option<u32> = opts.ssrc_filter;
    loop {
        if let Some(d) = opts.duration {
            if d > 0.0 && start.elapsed().as_secs_f64() >= d {
                break;
            }
        }
        match stream.recv() {
            Ok(Some(pkt)) => {
                if let Some(want) = opts.ssrc_filter {
                    if pkt.ssrc != want {
                        continue;
                    }
                }
                if let Some(ip) = opts.source_ip {
                    if pkt.source.ip() != ip {
                        continue;
                    }
                }
                if opts.output.is_some() {
                    match latched {
                        Some(want) if want != pkt.ssrc => continue,
                        None => latched = Some(pkt.ssrc),
                        _ => {}
                    }
                }
                // Use the first status beacon for naming/auxi, but do not
                // stall indefinitely if a daemon does not publish status on
                // this group: fall back to the packet/CLI metadata.
                let status = stream.status_channels.get(&pkt.ssrc).cloned();
                // K1JT file names need the frequency and demodulator from a
                // status beacon, as in pcmrecord.c.
                if status.is_none() && opts.jt {
                    continue;
                }
                let description = stream.frontend.description.clone();
                let session = sessions.entry(pkt.ssrc).or_insert_with(|| {
                    let mut s = Session::new(&pkt, opts, status.as_ref());
                    s.description = description.clone();
                    s
                });
                if let Some(st) = &status {
                    session.freq_hz = st.tune_freq;
                    session.demod = st.demod_type.name().to_string();
                    session.description = description;
                }
                let center = opts
                    .center_override
                    .or_else(|| status.as_ref().map(|s| s.tune_freq.round() as i64))
                    .unwrap_or(session.center_hz);
                session.set_center(center);
                if let Err(e) = session.write(&pkt, opts) {
                    eprintln!("pcmrecord: ssrc {:08x}: {e}", pkt.ssrc);
                    sessions.remove(&pkt.ssrc);
                    continue;
                }
                *packets += 1;
                if let Some(max) = opts.max_packets {
                    if *packets >= max {
                        break;
                    }
                }
            }
            Ok(None) => {
                let now = Instant::now();
                let stale: Vec<u32> = sessions
                    .iter()
                    .filter(|(_, s)| {
                        opts.timeout > 0.0
                            && now.duration_since(s.last_active).as_secs_f64() >= opts.timeout
                    })
                    .map(|(k, _)| *k)
                    .collect();
                for ssrc in stale {
                    if let Some(mut s) = sessions.remove(&ssrc) {
                        let _ = s.close_segment(true, opts);
                    }
                }
            }
            Err(e) => {
                eprintln!("pcmrecord: {e}");
                break;
            }
        }
    }
    for (_, mut s) in sessions {
        let _ = s.close_segment(true, opts);
    }
}

fn run_cat(stream: &mut AudioStream, opts: &Options, start: Instant, packets: &mut u64) {
    let mut cat = CatSink::new(opts);
    let mut latched = opts.ssrc_filter;
    let mut last_active = Instant::now();
    loop {
        if let Some(d) = opts.duration {
            if d > 0.0 && start.elapsed().as_secs_f64() >= d {
                break;
            }
        }
        match stream.recv() {
            Ok(Some(pkt)) => {
                if let Some(want) = opts.ssrc_filter {
                    if pkt.ssrc != want {
                        continue;
                    }
                }
                if let Some(ip) = opts.source_ip {
                    if pkt.source.ip() != ip {
                        continue;
                    }
                }
                match latched {
                    Some(want) if want != pkt.ssrc => continue,
                    None => latched = Some(pkt.ssrc),
                    _ => {}
                }
                if pkt.gap_samples > 0 {
                    let silence = gap_silence(pkt.gap_samples, pkt.channels, pkt.rate.max(1));
                    if !cat.write(&silence) {
                        break;
                    }
                }
                if !cat.write(&pkt.samples) {
                    break;
                }
                last_active = Instant::now();
                *packets += 1;
                if let Some(max) = opts.max_packets {
                    if *packets >= max {
                        break;
                    }
                }
            }
            Ok(None) => {
                if opts.timeout > 0.0 && last_active.elapsed().as_secs_f64() >= opts.timeout {
                    break;
                }
            }
            Err(e) => {
                eprintln!("pcmrecord: {e}");
                break;
            }
        }
    }
    cat.finish();
}

// ---------------------------------------------------------------------------
// Output sinks
// ---------------------------------------------------------------------------

enum FileSink {
    Wav(WavWriter),
    Raw { file: File, bytes: u64 },
    Ogg { writer: OggOpusWriter<File> },
}

impl FileSink {
    fn write_f32(&mut self, samples: &[f32]) -> io::Result<()> {
        match self {
            FileSink::Wav(w) => w.write_f32(samples),
            FileSink::Raw { file, bytes } => {
                let mut tmp = Vec::with_capacity(samples.len() * 2);
                for &s in samples {
                    tmp.extend_from_slice(&f32_to_i16_sat(s * 32768.0).to_le_bytes());
                }
                file.write_all(&tmp)?;
                *bytes += tmp.len() as u64;
                Ok(())
            }
            FileSink::Ogg { .. } => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Ogg sink accepts Opus packets, not PCM samples",
            )),
        }
    }

    fn write_opus(&mut self, packet: &[u8], samples: u32) -> io::Result<()> {
        match self {
            FileSink::Ogg { writer } => writer.write_packet(packet, samples),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Opus packets require an Ogg sink",
            )),
        }
    }

    fn data_bytes(&self) -> u64 {
        match self {
            FileSink::Wav(w) => w.data_bytes(),
            FileSink::Raw { bytes, .. } => *bytes,
            FileSink::Ogg { writer } => writer.audio_bytes(),
        }
    }

    fn set_center(&mut self, center: i64) -> io::Result<()> {
        match self {
            FileSink::Wav(w) => w.set_center_frequency(center),
            FileSink::Raw { .. } | FileSink::Ogg { .. } => Ok(()),
        }
    }

    fn finish(self) -> io::Result<()> {
        match self {
            FileSink::Wav(w) => w.finish(),
            FileSink::Raw { mut file, .. } => file.flush(),
            FileSink::Ogg { writer } => {
                writer.finish()?;
                Ok(())
            }
        }
    }
}

enum CatSink {
    Stdout,
    Child(Child),
}

impl CatSink {
    fn new(opts: &Options) -> Self {
        if let Some(cmd) = &opts.exec {
            let mut parts = cmd.split_whitespace();
            let prog = parts.next().unwrap_or("aplay");
            match Command::new(prog).args(parts).stdin(Stdio::piped()).spawn() {
                Ok(c) => return CatSink::Child(c),
                Err(e) => {
                    eprintln!("pcmrecord: {cmd}: {e}");
                    exit(1);
                }
            }
        }
        CatSink::Stdout
    }

    fn write(&mut self, samples: &[f32]) -> bool {
        let write = |out: &mut dyn Write| -> bool {
            for &s in samples {
                if out
                    .write_all(&f32_to_i16_sat(s * 32768.0).to_le_bytes())
                    .is_err()
                {
                    return false;
                }
            }
            // Pipes and stdout are consumed in real time; always flush.
            let _ = out.flush();
            true
        };
        match self {
            CatSink::Stdout => {
                let mut out = io::stdout().lock();
                write(&mut out)
            }
            CatSink::Child(c) => {
                if let Some(stdin) = &mut c.stdin {
                    write(stdin)
                } else {
                    true
                }
            }
        }
    }

    fn finish(mut self) {
        if let CatSink::Child(c) = &mut self {
            drop(c.stdin.take());
            let _ = c.wait();
        }
    }
}

// ---------------------------------------------------------------------------
// Naming
// ---------------------------------------------------------------------------

fn build_path(
    opts: &Options,
    ssrc: u32,
    start_ns: i64,
    freq_hz: f64,
    demod: &str,
    source: SocketAddr,
    segment: u32,
    ext: &str,
) -> PathBuf {
    if let Some(base) = &opts.output {
        let path = if segment == 0 {
            base.clone()
        } else {
            add_suffix(base, &format!("-{segment}"))
        };
        return unique_path(path);
    }
    let utc = utc_parts(start_ns, opts.jt).unwrap_or(Utc {
        year: 1970,
        mon: 1,
        day: 1,
        hour: 0,
        min: 0,
        sec: 0,
        tenths: 0,
    });
    let mut name = if opts.jt {
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z_{:.0}_{}",
            utc.year, utc.mon, utc.day, utc.hour, utc.min, utc.sec, freq_hz, demod
        )
    } else {
        format!(
            "{}k{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{}Z",
            ssrc, utc.year, utc.mon, utc.day, utc.hour, utc.min, utc.sec, utc.tenths
        )
    };
    if opts.prefix_source {
        name = format!("{}_{}", format_socket(&source), name);
    }
    if segment > 0 {
        name.push_str(&format!("-{segment}"));
    }
    let mut dir = opts.directory.clone();
    if opts.subdirs {
        dir = dir
            .join(ssrc.to_string())
            .join(utc.year.to_string())
            .join(utc.mon.to_string())
            .join(utc.day.to_string());
    }
    unique_path(dir.join(format!("{name}.{ext}")))
}

/// Deterministic Ogg bitstream serial for a recording segment.  Each file is
/// an independent logical stream, so collisions with other files are
/// harmless, but varying it avoids confusing players that compare serials.
fn ogg_serial(ssrc: u32, segment: u32) -> u32 {
    ssrc ^ segment.wrapping_mul(0x9e37_79b9)
}

fn add_suffix(path: &Path, suffix: &str) -> PathBuf {
    let parent = path.parent().unwrap_or(Path::new("."));
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("recording");
    let ext = path.extension().and_then(|s| s.to_str());
    let name = match ext {
        Some(ext) => format!("{stem}{suffix}.{ext}"),
        None => format!("{stem}{suffix}"),
    };
    parent.join(name)
}

fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    for n in 1..10_000 {
        let candidate = add_suffix(&path, &format!("-{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path
}
