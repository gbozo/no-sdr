//! The `radiod` daemon: front-end reader, multichannel downconversion,
//! demodulation, RTP output, status beacons and command channel.
//!
//! The receive path is threaded like the C original: a front-end reader feeds
//! a shared ring of completed forward-FFT frames, and every channel has its own
//! demodulator thread (see [`crate::pipeline`]).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Receiver, RecvTimeoutError, Sender};

use crate::channel::{dynamic_config, ChannelCommand, ChannelRuntime, CommandPacket};
use crate::config::{parse_number, Dictionary};
use crate::decoders::DecoderPersistence;
use crate::dsp::filter::{FilterInput, InputSpec};
use crate::frontend::{create_source, FrontendConfig, Source};
use crate::modes::{builtin_presets, load_presets, make_maddr, ChannelConfig, CHANNEL_KEYS};
use crate::multicast::{parse_dest, split_iface_suffix, UdpReceiver, UdpSender};
use crate::pipeline::{
    spawn_channel, spawn_fft_worker, spawn_raw_decoder, spawn_reader, tune_source, ChannelEvent,
    ChannelRequest, SharedInput, SourceCommand,
};
use crate::rawdecoders::RawDecoders;
use crate::status::{encode_frontend_status, ChannelStatus, DemodType, FrontendStatus};
use crate::util::power2dB;
use crate::{Error, Result, DEFAULT_STAT_PORT, PKTSIZE};

/// Configuration for a radiod instance.
#[derive(Debug, Clone)]
pub struct RadiodConfig {
    pub config_file: PathBuf,
    pub name: Option<String>,
    pub verbose: u8,
    pub demo: bool,
    pub blocktime: f64,
    pub overlap: usize,
}

impl RadiodConfig {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            config_file: path.into(),
            name: None,
            verbose: 0,
            demo: std::env::var("NODE_SDR_DEMO").ok().as_deref() == Some("1"),
            blocktime: crate::DEFAULT_BLOCKTIME,
            overlap: 5,
        }
    }
}

/// Public description of one configured channel.
#[derive(Debug, Clone)]
pub struct ChannelInfo {
    pub ssrc: u32,
    pub name: String,
    pub freq: f64,
    pub demod: DemodType,
}

struct ChannelHandle {
    ssrc: u32,
    /// Monotonic id assigned when this handle is created.  Dynamic channels
    /// can be deleted and recreated with the same SSRC, so the worker's
    /// `Finished` event must match this generation before the handle is
    /// removed; otherwise a stale exit could reap the replacement channel.
    generation: u64,
    /// Live configuration snapshot shared with the channel worker, so tune /
    /// filter / list queries and retune decisions see post-command values
    /// instead of the configuration captured at creation time.
    cfg: Arc<Mutex<ChannelConfig>>,
    /// The runtime is created in `Radiod::new` (so configuration errors are
    /// reported early) and moved into its worker thread by `run()`.
    runtime: Option<ChannelRuntime>,
    status: Arc<Mutex<ChannelStatus>>,
    cmd_tx: Option<Sender<ChannelRequest>>,
    join: Option<JoinHandle<()>>,
}

impl ChannelHandle {
    /// Whether a `Finished` event belongs to this exact handle.  SSRC alone is
    /// not enough: it can be reused by a newer generation.
    fn owns_finished(&self, ssrc: u32, generation: u64) -> bool {
        self.ssrc == ssrc && self.generation == generation
    }
}

/// One staggered all-channel poll (`radio_status.c`: `global_timer =
/// (i >> 2) + 1`, four channels per pass) waiting to be handed to workers.
struct StaggeredPoll {
    tag: u64,
    /// Client that asked for the poll.  Its status replies are unicast back to
    /// this address as well as published on the metadata group, so a tool
    /// pointed at a unicast status address (`-s 127.0.0.1`) still sees them.
    requester: Option<SocketAddr>,
    pending: VecDeque<u32>,
}

/// Paces all-channel polls so a single request does not make every worker
/// answer at once.  A newer poll replaces the queued one, which matches C
/// overwriting `chan->status.global_timer` on every all-channel request.
#[derive(Default)]
struct PollScheduler {
    queue: VecDeque<StaggeredPoll>,
    next_at: Option<Instant>,
}

impl PollScheduler {
    /// Channels answered per pass (`radio_status.c` uses `i >> 2`).
    const GROUP: usize = 4;

    fn schedule(
        &mut self,
        tag: u64,
        requester: Option<SocketAddr>,
        ssrcs: impl IntoIterator<Item = u32>,
        now: Instant,
    ) {
        self.queue.clear();
        self.queue.push_back(StaggeredPoll {
            tag,
            requester,
            pending: ssrcs.into_iter().collect(),
        });
        self.next_at = Some(now);
    }

    /// How long until the next group is due, if a poll is waiting.
    fn next_delay(&self, now: Instant) -> Option<Duration> {
        self.next_at.map(|t| t.saturating_duration_since(now))
    }

    /// Take the next group of `(ssrc, tag, requester)` requests that are due.
    fn due(&mut self, now: Instant, blocktime: Duration) -> Vec<(u32, u64, Option<SocketAddr>)> {
        let Some(at) = self.next_at else {
            return Vec::new();
        };
        if now < at {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(poll) = self.queue.front_mut() {
            for _ in 0..Self::GROUP {
                match poll.pending.pop_front() {
                    Some(ssrc) => out.push((ssrc, poll.tag, poll.requester)),
                    None => break,
                }
            }
        }
        if self
            .queue
            .front()
            .map(|p| p.pending.is_empty())
            .unwrap_or(true)
        {
            self.queue.pop_front();
        }
        self.next_at = if self.queue.is_empty() {
            None
        } else {
            Some(now + blocktime.max(Duration::from_millis(1)))
        };
        out
    }

    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// A running radiod instance.
pub struct Radiod {
    cfg: RadiodConfig,
    dict: Dictionary,
    preset_table: Arc<Dictionary>,
    source: Option<Box<dyn Source>>,
    input: Option<FilterInput>,
    spec: InputSpec,
    bus: Arc<SharedInput>,
    frontend: Arc<Mutex<FrontendStatus>>,
    frontend_cfg: FrontendConfig,
    channels: Vec<ChannelHandle>,
    template: ChannelConfig,
    status_addr: SocketAddr,
    /// Interface for the metadata/control sockets, taken from the `,iface`
    /// suffix on `[global] status` or the global `[global] iface`.
    status_iface: Option<String>,
    status_sender: Option<UdpSender>,
    metadata_ttl: u8,
    cmd_rx: Option<Receiver<CommandPacket>>,
    polls: PollScheduler,
    finish_rx: Receiver<ChannelEvent>,
    finish_tx: Sender<ChannelEvent>,
    running: Arc<AtomicBool>,
    started: bool,
    next_ssrc: u32,
    /// Next channel generation; see [`ChannelHandle::generation`].
    next_generation: u64,
    last_frontend_status: Instant,
    raw_decoders: Option<RawDecoders>,
    decoder_persistence: Option<Arc<DecoderPersistence>>,
    iface: Option<String>,
    dns: bool,
    fft_threads: usize,
    source_rate: f64,
    source_cmd_tx: Option<Sender<SourceCommand>>,
    rtcp: bool,
    sap: bool,
    hostname: Arc<String>,
    advertise: bool,
    static_avahi: bool,
    avahi: Vec<crate::report::AvahiAdvertisement>,
    prio: i32,
    affinity_cpus: Vec<usize>,
    next_cpu: usize,
}

impl Radiod {
    pub fn new(cfg: RadiodConfig) -> Result<Self> {
        let dict = Dictionary::load_with_dropins(&cfg.config_file)?;
        if let Some(tos) = dict
            .get("global", "tos")
            .and_then(|s| s.parse::<i32>().ok())
        {
            crate::multicast::set_default_tos(tos);
        }
        let dns = dict.get_bool("global", "dns", false);
        let mut blocktime = dict
            .get("global", "blocktime")
            .and_then(parse_number)
            .unwrap_or(cfg.blocktime);
        let overlap = dict
            .get("global", "overlap")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(cfg.overlap)
            .clamp(2, 16);
        let mut cfg = cfg;
        cfg.blocktime = blocktime;
        cfg.overlap = overlap;

        let preset_path = dict
            .get("global", "presets-file")
            .or_else(|| dict.get("global", "mode-file"))
            .or_else(|| dict.get("global", "presets"))
            .map(PathBuf::from);
        let preset_table = Arc::new(load_presets(preset_path.as_deref()));

        let mut frontend_cfg = FrontendConfig::from_dictionary(&dict)?;
        if cfg.demo {
            frontend_cfg.hardware = "sig_gen".into();
        }
        let source = create_source(&frontend_cfg)?;

        // Fundamental FFT block length; blocktime is recomputed from the
        // actual integer L like radio.c, rather than assumed.
        let l = ((source.sample_rate() * blocktime).round() as usize).max(64);
        blocktime = l as f64 / source.sample_rate();
        cfg.blocktime = blocktime;
        let mut input = FilterInput::new(l, source.sample_rate(), overlap);
        input.set_real_input(source.is_real());
        let spec = input.spec();

        let source_description = source.description();
        let mut frontend = FrontendStatus {
            description: if frontend_cfg.description_explicit
                && !frontend_cfg.description.is_empty()
            {
                frontend_cfg.description.clone()
            } else if source_description.is_empty() {
                frontend_cfg.description.clone()
            } else {
                source_description
            },
            samprate: source.sample_rate(),
            frequency: source.frequency(),
            calibrate: frontend_cfg.calibrate,
            isreal: source.is_real(),
            bitspersample: source.bits_per_sample() as i32,
            min_if: frontend_cfg.fe_low_edge_hz(),
            max_if: frontend_cfg.fe_high_edge_hz(),
            rf_level_cal: frontend_cfg.gaincal.unwrap_or(f32::NAN),
            rf_agc: source.agc_enabled(),
            filter_blocksize: input.block_len as i32,
            filter_fir_length: input.impulse_len as i32,
            lock: dict.get(&frontend_cfg.hardware, "frequency").is_some(),
            ..Default::default()
        };
        frontend.if_power = 0.0;

        let status_spec = dict.get_string("global", "status", "radiod.local");
        let (status_addr, status_iface) = resolve_status(&status_spec, dns)?;
        // A suffix on `status` applies to the metadata/control sockets, not to
        // channel outputs.
        let status_iface = status_iface.or_else(|| frontend_cfg.iface.clone());
        frontend.metadata_dest = Some(status_addr);
        // control.c uses DEFAULT_MCAST_TTL = 1 for the metadata/control
        // socket: TTL 0 only reaches the local host, so remote `control`
        // and `metadump` never see front-end or channel beacons.  Allow an
        // explicit [global] status-ttl override, but never accept 0.
        let metadata_ttl = metadata_ttl(&dict);
        let status_sender =
            UdpSender::new(status_addr, metadata_ttl, true, status_iface.as_deref()).ok();

        // Build the template from [global] settings, including the global preset.
        let mut template = ChannelConfig::default();
        template.name = "template".into();
        let mode = dict
            .get("global", "mode")
            .or_else(|| dict.get("global", "preset"))
            .unwrap_or("am");
        if preset_table.section(mode).is_some() {
            template.preset = mode.to_string();
            template.apply_section(&preset_table, mode, blocktime);
        }
        template.apply_section(&dict, "global", blocktime);
        template.freq = frontend.frequency;

        let fft_threads = dict
            .get("global", "fft-threads")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1)
            .min(15);
        let mut nd = dict
            .get("global", "ring")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(4)
            .clamp(2, 16);
        if nd < fft_threads + 1 {
            nd = fft_threads + 1;
        }
        let bus = SharedInput::new(nd, spec.points);
        let (finish_tx, finish_rx) = unbounded();
        let rtcp = radiod_rtcp_enabled(&dict);
        let sap = dict
            .get("global", "sap")
            .map(crate::config::parse_bool)
            .unwrap_or(false);
        let hostname = Arc::new(local_hostname());
        let advertise = dict.get_bool("global", "advertise", true);
        let static_avahi = dict.get_bool("global", "static", false);
        // Only opt-in: a realtime priority can starve the machine if the user
        // did not intend it.  C defaults channels to priority 1, but that
        // requires SCHED_FIFO privileges anyway.
        let prio = dict
            .get("global", "prio")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0);
        let affinity_cpus = if dict
            .get("global", "affinity")
            .map(crate::config::parse_bool)
            .unwrap_or(false)
        {
            crate::pipeline::online_cpus()
        } else {
            Vec::new()
        };

        let mut radiod = Self {
            cfg,
            dict,
            preset_table,
            dns,
            source: Some(source),
            input: Some(input),
            spec,
            bus,
            frontend: Arc::new(Mutex::new(frontend)),
            frontend_cfg,
            channels: Vec::new(),
            template,
            status_addr,
            status_iface,
            status_sender,
            metadata_ttl,
            cmd_rx: None,
            polls: PollScheduler::default(),
            finish_rx,
            finish_tx,
            running: Arc::new(AtomicBool::new(true)),
            started: false,
            next_ssrc: 1,
            next_generation: 0,
            last_frontend_status: Instant::now(),
            raw_decoders: None,
            decoder_persistence: None,
            iface: None,
            fft_threads,
            source_rate: 0.0,
            source_cmd_tx: None,
            rtcp,
            sap,
            hostname,
            advertise,
            static_avahi,
            avahi: Vec::new(),
            prio,
            affinity_cpus,
            next_cpu: 0,
        };
        radiod.iface = radiod.frontend_cfg.iface.clone();
        radiod.source_rate = radiod.frontend.lock().unwrap().samprate;
        radiod.raw_decoders = RawDecoders::new(&radiod.dict, "radiod")?;
        radiod.load_static_channels()?;
        // Pre-warm FFT plans for the shared input and every channel output.
        let mut sizes = vec![radiod.spec.points];
        for ch in &radiod.channels {
            if let Some(rt) = &ch.runtime {
                sizes.push(rt.filter.out_points);
                if let Some(f) = &rt.filter2 {
                    sizes.push(f.output.out_points);
                }
            }
        }
        if let Some(path) = dict_path(&radiod.dict, "wisdom-file") {
            crate::dsp::fft::prewarm_from_file(&path);
        }
        let n = crate::dsp::fft::prewarm(&sizes);
        if radiod.cfg.verbose > 0 {
            eprintln!("pre-warmed {n} FFT plans");
        }
        radiod.start_control()?;
        radiod.publish_services();
        Ok(radiod)
    }

    fn load_static_channels(&mut self) -> Result<()> {
        let hw = self.frontend_cfg.hardware.clone();
        let sections: Vec<String> = self
            .dict
            .section_names()
            .filter(|s| {
                !s.eq_ignore_ascii_case("global")
                    && !s.eq_ignore_ascii_case(&hw)
                    && !s.eq_ignore_ascii_case("soapy")
                    && self.dict.section(s).map(|x| !x.is_empty()).unwrap_or(false)
            })
            .map(str::to_string)
            .collect();
        let mut count = 0;
        for section in sections {
            if section.eq_ignore_ascii_case("hw") {
                continue;
            }
            let Some(sec) = self.dict.section(&section) else {
                continue;
            };
            let is_channel = sec.contains("freq")
                || sec.contains("raster")
                || sec.contains("except")
                || sec.contains("tone")
                || sec.contains("demod")
                || sec.contains("mode")
                || sec.contains("preset")
                || sec.contains("data");
            if !is_channel {
                continue;
            }
            if sec
                .get("decoder")
                .map(crate::decoders::is_raw_mode)
                .unwrap_or(false)
            {
                continue;
            }
            let presets = self.preset_table.clone();
            let mut cfg = ChannelConfig::from_section(
                &self.dict,
                &section,
                Some(presets.as_ref()),
                self.cfg.blocktime,
                self.cfg.overlap,
                &self.template,
            );
            if cfg.disable {
                continue;
            }
            let fe_rate = self.frontend.lock().unwrap().samprate;
            // modes.c ignores a channel rate above the front-end rate and
            // keeps the template/default value.
            if cfg.samprate as f64 > fe_rate {
                cfg.samprate = self.template.samprate;
            }
            let freqs = section_frequencies(sec);
            if freqs.is_empty() {
                // radio.c starts no channel when a section has no frequency
                // table, even if it has a preset/mode/data key.
                continue;
            }
            // All frequencies expanded from one section share the section's
            // multicast destination (modes.c); only the SSRC differs.
            let section_data = cfg.data.clone().or_else(|| {
                let global = self.dict.get_string("global", "data", "");
                if !global.is_empty() {
                    Some(global.to_string())
                } else {
                    Some(format!("{}.local", section.replace(' ', "-")))
                }
            });
            for (i, (freq, tone)) in freqs.into_iter().enumerate() {
                let mut c = cfg.clone();
                c.freq = freq;
                c.tone_freq = tone;
                c.name = if i == 0 {
                    section.clone()
                } else {
                    format!("{section}-{i}")
                };
                if c.data.is_none() {
                    c.data = section_data.clone();
                }
                c.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, self.dns);
                let ssrc = self.alloc_ssrc(c.freq);
                self.add_channel(c, ssrc)?;
                count += 1;
            }
        }
        if count == 0 {
            let mut c = self.template.clone();
            c.name = "default".into();
            c.freq = self.frontend.lock().unwrap().frequency;
            c.demod = DemodType::Linear;
            c.low = -5000.0;
            c.high = 5000.0;
            c.samprate = 12_000;
            c.data = Some("default.local".into());
            c.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, self.dns);
            let ssrc = self.alloc_ssrc(c.freq);
            self.add_channel(c, ssrc)?;
        }
        Ok(())
    }

    fn alloc_ssrc(&mut self, freq: f64) -> u32 {
        // radio.c: default static-channel SSRC is the frequency in kHz,
        // incrementing on collision.
        let mut ssrc = (freq / 1000.0).round() as i64;
        if ssrc <= 0 {
            ssrc = self.next_ssrc as i64;
        }
        let mut ssrc = ssrc as u32;
        while ssrc == 0 || ssrc == u32::MAX || self.channels.iter().any(|c| c.ssrc == ssrc) {
            ssrc = ssrc.wrapping_add(1);
        }
        self.next_ssrc = ssrc.wrapping_add(1);
        ssrc
    }

    /// Allocate the generation for a newly created [`ChannelHandle`].
    fn alloc_generation(&mut self) -> u64 {
        allocate_generation(&mut self.next_generation)
    }

    fn ensure_decoder_persistence(&mut self) -> Arc<DecoderPersistence> {
        if self.decoder_persistence.is_none() {
            self.decoder_persistence = Some(Arc::new(DecoderPersistence::from_dictionary(
                &self.dict, "radiod",
            )));
        }
        self.decoder_persistence.clone().unwrap()
    }

    fn add_channel(&mut self, cfg: ChannelConfig, ssrc: u32) -> Result<()> {
        let fe = self.frontend.lock().unwrap().clone();
        let mut rt = ChannelRuntime::new(
            cfg,
            ssrc,
            &self.spec,
            self.cfg.blocktime,
            &fe,
            self.iface.as_deref(),
        )?;
        if rt.decoder.is_some() {
            let persistence = self.ensure_decoder_persistence();
            rt.set_decoder_persistence(persistence);
        }
        let status = Arc::new(Mutex::new(rt.status(&fe)));
        let cfg = Arc::new(Mutex::new(rt.cfg.clone()));
        let generation = self.alloc_generation();
        self.channels.push(ChannelHandle {
            ssrc,
            generation,
            cfg,
            runtime: Some(rt),
            status,
            cmd_tx: None,
            join: None,
        });
        Ok(())
    }

    fn start_control(&mut self) -> Result<()> {
        // The command socket joins the status multicast group on the control
        // port.  Commands are simply datagrams sent there.
        let group = self.status_addr;
        let iface = self.status_iface.as_deref().or(self.iface.as_deref());
        let recv = match UdpReceiver::join(group, iface) {
            Ok(r) => r,
            Err(_) => UdpReceiver::bind(
                SocketAddr::new(
                    if group.is_ipv4() {
                        std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
                    } else {
                        std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
                    },
                    group.port(),
                ),
                None,
                iface,
            )?,
        };
        recv.set_read_timeout(Some(Duration::from_millis(250)))?;
        let (tx, rx): (Sender<CommandPacket>, Receiver<CommandPacket>) = unbounded();
        let running = self.running.clone();
        thread::Builder::new()
            .name("radio command".into())
            .spawn(move || {
                let mut buf = vec![0u8; PKTSIZE];
                while running.load(Ordering::Relaxed) {
                    match recv.recv(&mut buf) {
                        Ok((n, src)) if n >= 2 => {
                            if buf[0] != 1 {
                                continue;
                            }
                            let pkt = crate::channel::decode_commands(&buf[1..n], src);
                            if tx.send(pkt).is_err() {
                                break;
                            }
                        }
                        Ok(_) => {}
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(_) => break,
                    }
                }
            })?;
        self.cmd_rx = Some(rx);
        Ok(())
    }

    pub fn frontend_status(&self) -> FrontendStatus {
        self.frontend.lock().unwrap().clone()
    }

    /// Snapshot of the configured channels.
    pub fn channels(&self) -> Vec<ChannelInfo> {
        self.channels
            .iter()
            .map(|c| {
                let cfg = c.cfg.lock().unwrap();
                ChannelInfo {
                    ssrc: c.ssrc,
                    name: cfg.name.clone(),
                    freq: cfg.freq,
                    demod: cfg.demod,
                }
            })
            .collect()
    }

    /// Best-effort Avahi/DNS-SD advertisements, matching avahi_start() in C.
    fn publish_services(&mut self) {
        if !self.advertise {
            return;
        }
        use crate::report::{publish_avahi, AvahiService, KA9Q_CTL_SERVICE, KA9Q_RADIO_SERVICE};
        let dns_name = format!("{}.local", self.hostname);
        let mut ads = Vec::new();
        let control_name = self
            .dict
            .get_string("global", "status", "radiod")
            .to_string();
        let control_txt = vec![format!("TTL={}", self.metadata_ttl)];
        let control = AvahiService {
            name: &control_name,
            service_type: KA9Q_CTL_SERVICE,
            port: self.status_addr.port(),
            dns_name: &dns_name,
            address: None,
            txt: &control_txt,
        };
        if let Ok(a) = publish_avahi(&control, self.static_avahi) {
            ads.push(a);
        }
        for ch in &self.channels {
            let cfg = ch.cfg.lock().unwrap().clone();
            if !cfg.advertise {
                continue;
            }
            let Some(dest) = cfg.dest else { continue };
            let service_type = if matches!(
                cfg.encoding,
                crate::rtp::Encoding::Opus | crate::rtp::Encoding::OpusVoip
            ) {
                "_opus._udp"
            } else {
                KA9Q_RADIO_SERVICE
            };
            let txt = vec![format!("TTL={}", cfg.ttl)];
            let service = AvahiService {
                name: &cfg.name,
                service_type,
                port: dest.port(),
                dns_name: &dns_name,
                address: None,
                txt: &txt,
            };
            if let Ok(a) = publish_avahi(&service, self.static_avahi) {
                ads.push(a);
            }
        }
        self.avahi.extend(ads);
    }

    fn send_frontend_status(&self, dest: Option<SocketAddr>) {
        let frontend = self.frontend.lock().unwrap().clone();
        let packet = encode_frontend_status(&frontend);
        if let Some(dst) = dest {
            if let Some(s) = &self.status_sender {
                let _ = s.send_to(&packet, &dst);
            }
        } else if let Some(s) = &self.status_sender {
            let _ = s.send(&packet);
        }
    }

    fn handle_command(&mut self, pkt: CommandPacket) -> Result<()> {
        if pkt.is_poll {
            // Polls are serviced by the channel workers so they produce fresh
            // spectrum/audio status and refresh the lifetime timer, as C does.
            match pkt.ssrc {
                0 => {
                    // Answer the requester directly as well as on the metadata
                    // group: a tool using a unicast status address never sees
                    // the group copy.
                    self.send_frontend_status(None);
                    self.send_frontend_status(Some(pkt.source));
                }
                0xffff_ffff => {
                    // radio_status.c staggers all-channel polls: `global_timer
                    // = (i >> 2) + 1`, i.e. four channels per pass, so a poll
                    // cannot produce a burst of status packets.  The workers
                    // answer on the global metadata group and unicast to the
                    // requester, and a poll does not restart the self-destruct
                    // timers.
                    self.send_frontend_status(None);
                    self.send_frontend_status(Some(pkt.source));
                    let ssrcs: Vec<u32> = self.channels.iter().map(|c| c.ssrc).collect();
                    self.polls
                        .schedule(pkt.tag, Some(pkt.source), ssrcs, Instant::now());
                }
                ssrc => {
                    if !self.channels.iter().any(|c| c.ssrc == ssrc) {
                        self.create_dynamic(pkt.ssrc, &pkt)?;
                    }
                    if let Some(ch) = self.channels.iter().find(|c| c.ssrc == ssrc) {
                        if let Some(tx) = &ch.cmd_tx {
                            let _ = tx.send(ChannelRequest {
                                tag: pkt.tag,
                                commands: Vec::new(),
                                reply: Some(pkt.source),
                                global_poll: false,
                            });
                        }
                    }
                }
            }
            return Ok(());
        }
        let ssrc = pkt.ssrc;
        if ssrc == 0 {
            let locked = self.frontend.lock().unwrap().lock;
            for cmd in pkt.commands {
                if let ChannelCommand::SetFirstLo(f) = cmd {
                    if locked {
                        continue;
                    }
                    let tx = self.reader_cmd_tx()?;
                    let actual = tune_source(&tx, f.abs())?;
                    self.frontend.lock().unwrap().frequency = actual;
                    // Channels keep their requested tune frequency; their
                    // bin shift is recomputed from the new LO each block.
                }
            }
            return Ok(());
        }
        let exists = self.channels.iter().any(|c| c.ssrc == ssrc);
        if !exists && ssrc != u32::MAX {
            self.create_dynamic(ssrc, &pkt)?;
        }
        // Retune the front end before touching channel state if any command
        // asks for a frequency outside the current passband.
        if let Some(f) = pkt.commands.iter().find_map(|c| match c {
            ChannelCommand::SetFrequency(f) => Some(*f),
            _ => None,
        }) {
            let half = self.source_rate * self.frontend_cfg.if_fraction as f64;
            let fudge = 1000.0;
            let current = self.frontend.lock().unwrap().frequency;
            let (low, high) = self
                .channels
                .iter()
                .find(|c| c.ssrc == ssrc)
                .map(|c| {
                    let cfg = c.cfg.lock().unwrap();
                    (cfg.low, cfg.high)
                })
                .unwrap_or((-5000.0, 5000.0));
            // Retune only when the requested channel would fall outside the
            // front-end passband, like set_freq() in radio.c.
            if f + (high as f64) > current + half - fudge
                || f + (low as f64) < current - half + fudge
            {
                if let Ok(tx) = self.reader_cmd_tx() {
                    if let Ok(actual) = tune_source(&tx, f) {
                        self.frontend.lock().unwrap().frequency = actual;
                    }
                }
            }
        }
        if let Some(ch) = self.channels.iter().find(|c| c.ssrc == ssrc) {
            if let Some(tx) = &ch.cmd_tx {
                let _ = tx.send(ChannelRequest {
                    tag: pkt.tag,
                    commands: pkt.commands,
                    reply: Some(pkt.source),
                    global_poll: false,
                });
            }
        }
        Ok(())
    }

    /// Hand the next group of a staggered all-channel poll to its workers
    /// (`radio_status.c` sets `global_timer`; `radio.c response()` sends the
    /// status when the countdown expires).
    fn service_staggered_polls(&mut self) {
        let blocktime = Duration::from_secs_f64(self.cfg.blocktime.max(1e-3));
        for (ssrc, tag, requester) in self.polls.due(Instant::now(), blocktime) {
            if let Some(ch) = self.channels.iter().find(|c| c.ssrc == ssrc) {
                if let Some(tx) = &ch.cmd_tx {
                    let _ = tx.send(ChannelRequest {
                        tag,
                        commands: Vec::new(),
                        reply: requester,
                        global_poll: true,
                    });
                }
            }
        }
    }

    fn take_cpu(&mut self) -> Option<usize> {
        if self.affinity_cpus.is_empty() {
            return None;
        }
        let cpu = self.affinity_cpus[self.next_cpu % self.affinity_cpus.len()];
        self.next_cpu = self.next_cpu.wrapping_add(1);
        Some(cpu)
    }

    fn reader_cmd_tx(&self) -> Result<Sender<SourceCommand>> {
        // The sender is stored in a slot that exists only while `run()` is
        // active; clone it out of the shared option.
        self.source_cmd_tx
            .as_ref()
            .cloned()
            .ok_or_else(|| Error::other("front-end reader is not running"))
    }

    fn create_dynamic(&mut self, ssrc: u32, pkt: &CommandPacket) -> Result<()> {
        let template = self.template.clone();
        let mut cfg = dynamic_config(&self.dict, ssrc, &template, self.cfg.blocktime);
        let (fe_freq, fe_rate) = {
            let fe = self.frontend.lock().unwrap();
            (fe.frequency, fe.samprate)
        };
        if cfg.samprate as f64 > fe_rate {
            cfg.samprate = template.samprate;
        }
        cfg.freq = fe_freq;
        for cmd in &pkt.commands {
            if let ChannelCommand::SetFrequency(f) = cmd {
                cfg.freq = *f;
            }
            if let ChannelCommand::SetPreset(p) = cmd {
                if self.preset_table.section(p).is_some() {
                    cfg.apply_section(&self.preset_table, p, self.cfg.blocktime);
                }
            }
        }
        cfg.apply_demod_defaults();
        // Dynamic channels inherit the `[global] data` group verbatim.  If no
        // data target was configured at all, C's template has none; fall back
        // to a name derived from the SSRC like this port always has.
        if cfg.dest.is_none() {
            if cfg.data.is_none() {
                cfg.data = Some(format!("ssrc-{ssrc:08x}.local"));
            }
            cfg.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, self.dns);
        }
        let fe = self.frontend.lock().unwrap().clone();
        let mut runtime = ChannelRuntime::new(
            cfg,
            ssrc,
            &self.spec,
            self.cfg.blocktime,
            &fe,
            self.iface.as_deref(),
        )?;
        if runtime.decoder.is_some() {
            let persistence = self.ensure_decoder_persistence();
            runtime.set_decoder_persistence(persistence);
        }
        let status = Arc::new(Mutex::new(runtime.status(&fe)));
        let cfg = Arc::new(Mutex::new(runtime.cfg.clone()));
        let generation = self.alloc_generation();
        self.channels.push(ChannelHandle {
            ssrc,
            generation,
            cfg,
            runtime: Some(runtime),
            status,
            cmd_tx: None,
            join: None,
        });
        if self.started {
            let i = self.channels.len() - 1;
            self.start_channel(i);
        }
        Ok(())
    }

    /// Move a prepared runtime into a worker thread.
    fn start_channel(&mut self, index: usize) {
        let Some(runtime) = self.channels[index].runtime.take() else {
            return;
        };
        let (tx, rx) = unbounded();
        self.channels[index].cmd_tx = Some(tx);
        let cpu = self.take_cpu();
        let handle = spawn_channel(
            runtime,
            self.bus.cursor(),
            self.channels[index].generation,
            self.frontend.clone(),
            self.spec,
            self.cfg.blocktime,
            self.preset_table.clone(),
            rx,
            self.finish_tx.clone(),
            self.channels[index].status.clone(),
            self.channels[index].cfg.clone(),
            self.status_addr,
            self.metadata_ttl,
            self.iface.clone(),
            self.source_cmd_tx.clone(),
            self.rtcp,
            self.sap,
            self.hostname.clone(),
            self.running.clone(),
            self.prio,
            cpu,
        );
        self.channels[index].join = Some(handle);
    }

    fn reap_finished(&mut self) {
        while let Ok(ChannelEvent::Finished { ssrc, generation }) = self.finish_rx.try_recv() {
            // Match the generation too: the SSRC may already belong to a newer
            // handle created after this worker was asked to exit.
            let Some(i) = finished_channel_index(&self.channels, ssrc, generation) else {
                continue;
            };
            let mut ch = self.channels.remove(i);
            ch.cmd_tx = None;
            if let Some(h) = ch.join.take() {
                let _ = h.join();
            }
        }
    }

    /// Run until an error or a shutdown request.
    pub fn run(&mut self) -> Result<()> {
        let mut source = self
            .source
            .take()
            .ok_or_else(|| Error::other("front end already started"))?;
        // Apply configured calibration/gain/attenuation/bias before the reader
        // starts, like the C driver setup path.
        if self.frontend_cfg.calibrate != 0.0 {
            let _ = source.set_calibration(self.frontend_cfg.calibrate);
        }
        if self.frontend_cfg.ppm != 0 {
            let _ = source.set_ppm(self.frontend_cfg.ppm);
        }
        if self.frontend_cfg.direct_sampling != 0 {
            let _ = source.set_direct_sampling(self.frontend_cfg.direct_sampling);
        }
        if self.frontend_cfg.offset_tuning {
            let _ = source.set_offset_tuning(true);
        }
        if self.frontend_cfg.agc {
            let _ = source.set_agc(true);
        }
        if let Some(gain) = self.frontend_cfg.gain {
            if let Ok(actual) = source.set_gain(gain) {
                self.frontend.lock().unwrap().rf_gain = actual;
            }
        }
        if let Some(atten) = self.frontend_cfg.atten {
            if let Ok(actual) = source.set_attenuation(atten.abs()) {
                self.frontend.lock().unwrap().rf_atten = actual;
            }
        }
        if self.frontend_cfg.bias {
            let _ = source.set_bias_tee(true);
        }
        // Static channels are started with set_freq() in radio.c; move the LO
        // if the configured front-end frequency does not cover the first
        // channel that needs it.
        if !self.frontend.lock().unwrap().lock {
            let half = source.sample_rate() * self.frontend_cfg.if_fraction as f64;
            let current = self.frontend.lock().unwrap().frequency;
            let mut retune = None;
            for c in &self.channels {
                let cfg = c.cfg.lock().unwrap();
                if cfg.freq + (cfg.high as f64) > current + half
                    || cfg.freq + (cfg.low as f64) < current - half
                {
                    retune = Some(cfg.freq);
                    break;
                }
            }
            if let Some(freq) = retune {
                if let Ok(actual) = source.tune(freq) {
                    self.frontend.lock().unwrap().frequency = actual;
                }
            }
        }
        // Sources that track their own gain (SoapySDR reports the device's
        // default) seed the status so scale_AD matches the hardware even when
        // the config only sets attenuation.
        if let Some(gain) = source.gain_db() {
            let mut fe = self.frontend.lock().unwrap();
            if fe.rf_gain.is_nan() {
                fe.rf_gain = gain;
            }
        }
        // Attenuation set through a hardware-specific key (an SDRplay LNA
        // state, an ELAD switch, `hf-att`) is already in force; seed the
        // status so `scale_AD` charges it against the samples.
        if let Some(atten) = source.attenuation_db() {
            let mut fe = self.frontend.lock().unwrap();
            if fe.rf_atten.is_nan() {
                fe.rf_atten = atten;
            }
        }
        self.frontend.lock().unwrap().rf_agc = source.agc_enabled();
        self.send_frontend_status(None);
        let input = self
            .input
            .take()
            .ok_or_else(|| Error::other("input filter already started"))?;
        let (cmd_tx, cmd_rx) = unbounded();
        self.source_cmd_tx = Some(cmd_tx.clone());
        let (raw_tx, raw_rx) = if self.raw_decoders.is_some() {
            let (t, r) = unbounded();
            (Some(t), Some(r))
        } else {
            (None, None)
        };
        let (fft_tx, fft_rx) = if self.fft_threads > 0 {
            // Bound the number of in-flight jobs so a fast worker can never
            // lap a slow one and overwrite a ring slot still in use.
            let capacity = self.bus.nd().saturating_sub(self.fft_threads).max(1);
            let (t, r) = bounded(capacity);
            (Some(t), Some(r))
        } else {
            (None, None)
        };
        let pace = self.cfg.demo || self.frontend_cfg.hardware == "sig_gen";
        let reader_cpu = self.take_cpu();
        let reader = spawn_reader(
            source,
            input,
            self.bus.clone(),
            self.frontend.clone(),
            self.running.clone(),
            cmd_rx,
            raw_tx,
            fft_tx,
            pace,
            self.prio,
            reader_cpu,
        );
        let mut fft_workers = Vec::new();
        if let Some(rx) = fft_rx {
            for _ in 0..self.fft_threads {
                let cpu = self.take_cpu();
                fft_workers.push(spawn_fft_worker(
                    rx.clone(),
                    self.bus.clone(),
                    self.running.clone(),
                    self.prio,
                    cpu,
                ));
            }
        }
        let decoder_worker = if let (Some(rx), Some(decoders)) = (raw_rx, self.raw_decoders.take())
        {
            Some(spawn_raw_decoder(
                decoders,
                rx,
                self.running.clone(),
                self.cfg.verbose,
            ))
        } else {
            None
        };
        for i in 0..self.channels.len() {
            self.start_channel(i);
        }
        self.started = true;

        while self.running.load(Ordering::Relaxed) {
            // Wake up in time for the next staggered poll group, otherwise
            // poll the command socket at the usual cadence.
            let timeout = self
                .polls
                .next_delay(Instant::now())
                .unwrap_or(Duration::from_millis(50))
                .clamp(Duration::from_millis(1), Duration::from_millis(50));
            let packet = match self.cmd_rx.as_ref() {
                Some(rx) => match rx.recv_timeout(timeout) {
                    Ok(p) => Some(p),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => {
                        thread::sleep(timeout);
                        None
                    }
                },
                None => {
                    thread::sleep(timeout);
                    None
                }
            };
            if let Some(pkt) = packet {
                if let Err(e) = self.handle_command(pkt) {
                    if self.cfg.verbose > 0 {
                        eprintln!("command error: {e}");
                    }
                }
            }
            if !self.polls.is_empty() {
                self.service_staggered_polls();
            }
            self.reap_finished();
            if self.last_frontend_status.elapsed() >= Duration::from_secs(1) {
                self.last_frontend_status = Instant::now();
                self.send_frontend_status(None);
                if let Some(persistence) = &self.decoder_persistence {
                    persistence.maybe_purge();
                }
            }
        }

        // Shut down the reader first so no new frames are published, then let
        // the channel workers drain the ring and exit.
        self.running.store(false, Ordering::Relaxed);
        if let Some(tx) = &self.source_cmd_tx {
            let _ = tx.send(SourceCommand::Shutdown);
        }
        let _ = reader.join();
        for h in fft_workers {
            let _ = h.join();
        }
        if let Some(h) = decoder_worker {
            let _ = h.join();
        }
        for ch in &mut self.channels {
            ch.cmd_tx = None;
            if let Some(h) = ch.join.take() {
                let _ = h.join();
            }
        }
        self.source_cmd_tx = None;
        Ok(())
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }

    pub fn running_flag(&self) -> Arc<AtomicBool> {
        self.running.clone()
    }

    /// List the configured channels with their SSRC.
    pub fn list_channels(&self) -> Vec<(u32, String, f64, DemodType)> {
        self.channels
            .iter()
            .map(|c| {
                let cfg = c.cfg.lock().unwrap();
                (c.ssrc, cfg.name.clone(), cfg.freq, cfg.demod)
            })
            .collect()
    }
}

/// Expand a section's `raster`, `freq` and `except` directives exactly like
/// `process_section()` in radio.c.  The returned tones come from
/// `tone`/`toneN`, `pl`/`plN` or `ctcss`/`ctcssN`.
fn section_frequencies(sec: &crate::config::Section) -> Vec<(f64, f32)> {
    let mut freqs: Vec<(f64, f32)> = Vec::new();
    let tone = |i: i32| -> f32 {
        let suffix = if i < 0 { String::new() } else { i.to_string() };
        for base in ["tone", "pl", "ctcss"] {
            if let Some(v) = sec.get(&format!("{base}{suffix}")) {
                if let Some(x) = parse_number(v) {
                    return x.abs() as f32;
                }
            }
        }
        0.0
    };
    // raster/raster0..9 = "start stop step"
    for i in -1..10 {
        let key = if i < 0 {
            "raster".to_string()
        } else {
            format!("raster{i}")
        };
        let Some(value) = sec.get(&key) else {
            continue;
        };
        let tokens: Vec<f64> = value
            .split_whitespace()
            .filter_map(|t| crate::config::parse_frequency(t, true))
            .collect();
        if tokens.len() < 3 || tokens[0] <= 0.0 || tokens[1] <= 0.0 || tokens[2] <= 0.0 {
            continue;
        }
        let (mut start, mut stop, step) = (tokens[0], tokens[1], tokens[2]);
        if start > stop {
            std::mem::swap(&mut start, &mut stop);
        }
        let t = tone(i);
        let mut f = start;
        while f < stop {
            freqs.push((f, t));
            f += step;
        }
    }
    // freq/freq0..9 = whitespace separated frequency list
    for i in -1..10 {
        let key = if i < 0 {
            "freq".to_string()
        } else {
            format!("freq{i}")
        };
        let Some(value) = sec.get(&key) else {
            continue;
        };
        let t = tone(i);
        for token in value.split_whitespace() {
            if let Some(f) = crate::config::parse_frequency(token, true) {
                if f >= 0.0 {
                    freqs.push((f, t));
                }
            }
        }
    }
    // except/except0..9 removes exact frequency matches
    let mut excluded: Vec<f64> = Vec::new();
    for i in -1..10 {
        let key = if i < 0 {
            "except".to_string()
        } else {
            format!("except{i}")
        };
        if let Some(value) = sec.get(&key) {
            excluded.extend(
                value
                    .split_whitespace()
                    .filter_map(|t| crate::config::parse_frequency(t, true)),
            );
        }
    }
    if !excluded.is_empty() {
        freqs.retain(|(f, _)| !excluded.iter().any(|e| (e - f).abs() < 1e-6));
    }
    freqs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    freqs
}

/// Print the compiled configuration (for `radiod -n`/diagnostics).
pub fn dump_config(dict: &Dictionary) {
    print!("{dict}");
}

/// Load and validate a configuration without starting a radio.
pub fn validate_config(path: &PathBuf) -> Result<usize> {
    let dict = Dictionary::load_with_dropins(path)?;
    let mut bad = 0;
    let hw = dict.get_string("global", "hardware", "sig_gen");
    for sec in dict.section_names() {
        if sec.eq_ignore_ascii_case("global") || sec.eq_ignore_ascii_case(hw) {
            continue;
        }
        bad += dict.validate_section(sec, CHANNEL_KEYS);
    }
    Ok(bad)
}

/// Build a default config template for use by tools.
pub fn default_template() -> ChannelConfig {
    let mut c = ChannelConfig::default();
    c.demod = DemodType::Linear;
    c.name = "default".into();
    c
}

/// The built-in presets, exposed for the command line tools.
pub fn presets() -> Dictionary {
    builtin_presets()
}

/// Format a status summary the way `monitor` prints it.
pub fn format_status(frontend: &FrontendStatus, ch: &ChannelStatus) -> String {
    format!(
        "{}: {:08x} {:>10.4} MHz {} bw {:.0}..{:.0} out {} Hz {} snr {:.1} dB",
        frontend.description,
        ch.ssrc,
        ch.tune_freq / 1e6,
        ch.demod_type.name(),
        ch.filter_low,
        ch.filter_high,
        ch.output_samprate,
        ch.output_encoding.name(),
        power2dB(ch.fm_snr).max(power2dB(ch.pll_snr)).max(-99.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_template_is_linear() {
        assert_eq!(default_template().demod, DemodType::Linear);
    }

    /// radio_status.c staggers all-channel polls: `global_timer = (i >> 2) + 1`
    /// means four channels answer per pass, one pass per block time.
    #[test]
    fn all_channel_polls_are_staggered_four_at_a_time() {
        let mut polls = PollScheduler::default();
        let now = Instant::now();
        let blocktime = Duration::from_millis(20);
        let requester: SocketAddr = "127.0.0.1:45678".parse().unwrap();
        polls.schedule(0xabc, Some(requester), 1..=10u32, now);

        let first = polls.due(now, blocktime);
        assert_eq!(
            first,
            vec![
                (1, 0xabc, Some(requester)),
                (2, 0xabc, Some(requester)),
                (3, 0xabc, Some(requester)),
                (4, 0xabc, Some(requester))
            ]
        );
        // The next group waits one block time.
        assert!(polls
            .due(now + Duration::from_millis(5), blocktime)
            .is_empty());
        let second = polls.due(now + blocktime, blocktime);
        assert_eq!(
            second,
            vec![
                (5, 0xabc, Some(requester)),
                (6, 0xabc, Some(requester)),
                (7, 0xabc, Some(requester)),
                (8, 0xabc, Some(requester))
            ]
        );
        let third = polls.due(now + blocktime * 2, blocktime);
        assert_eq!(
            third,
            vec![(9, 0xabc, Some(requester)), (10, 0xabc, Some(requester))]
        );
        assert!(polls.is_empty());
        assert!(polls.due(now + blocktime * 3, blocktime).is_empty());
    }

    /// A newer all-channel poll replaces the queued one, like C overwriting
    /// `chan->status.global_timer`.
    #[test]
    fn newer_all_channel_poll_replaces_the_pending_one() {
        let mut polls = PollScheduler::default();
        let now = Instant::now();
        polls.schedule(1, None, [1u32, 2, 3], now);
        polls.schedule(2, None, [4u32, 5], now);
        assert_eq!(
            polls.due(now, Duration::from_millis(20)),
            vec![(4, 2, None), (5, 2, None)]
        );
        assert!(polls.is_empty());
    }

    /// An empty channel list still clears the scheduler so the run loop does
    /// not spin on it.
    #[test]
    fn empty_channel_list_completes_immediately() {
        let mut polls = PollScheduler::default();
        let now = Instant::now();
        polls.schedule(9, None, Vec::<u32>::new(), now);
        assert!(polls.due(now, Duration::from_millis(20)).is_empty());
        assert!(polls.is_empty());
        assert!(polls.next_delay(now).is_none());
    }

    #[test]
    fn raster_freq_and_except_expand_like_c() {
        let d = Dictionary::parse(
            "[S]\nraster1 = 100.0m 100.1m 50k\ntone1 = 88.5\nfreq = 99.0m\nexcept = 100.05m\n",
        )
        .unwrap();
        let freqs = section_frequencies(d.section("S").unwrap());
        let hz: Vec<f64> = freqs.iter().map(|(f, _)| *f).collect();
        assert_eq!(hz, vec![99_000_000.0, 100_000_000.0]);
        // raster tone1 applies to the raster frequencies
        assert!((freqs[1].1 - 88.5).abs() < 1e-6);
    }

    /// control.c's metadata TTL is 1 (LAN-only); TTL 0 would keep beacons on
    /// the local host where remote `control`/`metadump` never see them.
    #[test]
    fn metadata_ttl_defaults_to_one_and_rejects_zero() {
        let base = Dictionary::parse("[global]\n").unwrap();
        assert_eq!(metadata_ttl(&base), 1);
        let zero = Dictionary::parse("[global]\nstatus-ttl = 0\n").unwrap();
        assert_eq!(metadata_ttl(&zero), 1);
        let custom = Dictionary::parse("[global]\nstatus-ttl = 7\n").unwrap();
        assert_eq!(metadata_ttl(&custom), 7);
        let global = Dictionary::parse("[global]\nttl = 3\n").unwrap();
        assert_eq!(metadata_ttl(&global), 3);
        // status-ttl wins over the channel output TTL.
        let both = Dictionary::parse("[global]\nttl = 3\nstatus-ttl = 2\n").unwrap();
        assert_eq!(metadata_ttl(&both), 2);
    }

    /// The configured status port is kept (only channel status beacons use
    /// 5006), and a `,iface` suffix rides along for the metadata sockets.
    #[test]
    fn status_target_keeps_port_and_interface() {
        let (addr, iface) = resolve_status("239.1.2.3:5017", false).unwrap();
        assert_eq!(addr, "239.1.2.3:5017".parse::<SocketAddr>().unwrap());
        assert!(iface.is_none());

        let (addr, iface) = resolve_status("site.example,eth0", false).unwrap();
        let want = SocketAddr::new(
            std::net::Ipv4Addr::from(make_maddr("site.example")).into(),
            DEFAULT_STAT_PORT,
        );
        assert_eq!(addr, want);
        assert_eq!(iface.as_deref(), Some("eth0"));

        // A zero port falls back to the standard status port.
        let (addr, _) = resolve_status("239.1.2.3:0", false).unwrap();
        assert_eq!(addr.port(), DEFAULT_STAT_PORT);
    }

    fn test_channel_handle(ssrc: u32, generation: u64) -> ChannelHandle {
        ChannelHandle {
            ssrc,
            generation,
            cfg: Arc::new(Mutex::new(ChannelConfig::default())),
            runtime: None,
            status: Arc::new(Mutex::new(ChannelStatus::default())),
            cmd_tx: None,
            join: None,
        }
    }

    /// Channel generations are monotonic and nonzero.
    #[test]
    fn channel_generations_are_monotonic() {
        let mut counter = 0;
        assert_eq!(allocate_generation(&mut counter), 1);
        assert_eq!(allocate_generation(&mut counter), 2);
        assert_eq!(allocate_generation(&mut counter), 3);
        counter = u64::MAX;
        assert_eq!(allocate_generation(&mut counter), 1);
    }

    /// A delete/recreate reuses the SSRC, so the old worker's `Finished` event
    /// must not reap the replacement handle.
    #[test]
    fn finished_event_reaps_only_the_matching_generation() {
        let channels = vec![test_channel_handle(0x1234_5678, 2)];
        assert_eq!(finished_channel_index(&channels, 0x1234_5678, 1), None);
        assert_eq!(finished_channel_index(&channels, 0x1234_5678, 2), Some(0));
        assert_eq!(finished_channel_index(&channels, 0x8765_4321, 2), None);

        // The stale (generation 1) exit leaves the recreated channel alone.
        let mut live = channels;
        if let Some(i) = finished_channel_index(&live, 0x1234_5678, 1) {
            live.remove(i);
        }
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].generation, 2);

        // The current generation's exit removes exactly that handle.
        if let Some(i) = finished_channel_index(&live, 0x1234_5678, 2) {
            live.remove(i);
        }
        assert!(live.is_empty());
    }
}

fn dict_path(dict: &Dictionary, key: &str) -> Option<std::path::PathBuf> {
    dict.get("global", key).map(std::path::PathBuf::from)
}

/// Resolve `[global] status` (`name[:port][,iface]`, as C's `resolve_mcast`
/// accepts) to the metadata/control group and its optional interface.
fn resolve_status(spec: &str, dns: bool) -> Result<(SocketAddr, Option<String>)> {
    let (name, iface) = split_iface_suffix(spec);
    let addr = if dns {
        parse_dest(name, DEFAULT_STAT_PORT).or_else(|_| {
            let ip = std::net::Ipv4Addr::from(make_maddr(name));
            Ok::<_, Error>(SocketAddr::new(ip.into(), DEFAULT_STAT_PORT))
        })?
    } else if let Ok(mut sa) = name.parse::<SocketAddr>() {
        if sa.port() == 0 {
            sa.set_port(DEFAULT_STAT_PORT);
        }
        sa
    } else if let Ok(ip) = name.parse::<std::net::IpAddr>() {
        SocketAddr::new(ip, DEFAULT_STAT_PORT)
    } else {
        let ip = std::net::Ipv4Addr::from(make_maddr(name));
        SocketAddr::new(ip.into(), DEFAULT_STAT_PORT)
    };
    Ok((addr, iface.map(str::to_string)))
}

fn metadata_ttl(dict: &Dictionary) -> u8 {
    // `status-ttl` is the explicit metadata override; otherwise honour the
    // global output TTL.  Both are clamped away from 0 because TTL 0 keeps
    // beacons on the local host.
    dict.get("global", "status-ttl")
        .or_else(|| dict.get("global", "ttl"))
        .and_then(parse_number)
        .map(|v| v.clamp(1.0, 255.0) as u8)
        .unwrap_or(1)
}

/// Advance a channel generation counter.  Generations are monotonic and never
/// zero; after the (unreachable) `u64` wrap they restart at 1.
fn allocate_generation(counter: &mut u64) -> u64 {
    *counter = counter.wrapping_add(1);
    if *counter == 0 {
        *counter = 1;
    }
    *counter
}

/// Locate the handle owned by a `Finished` event.  Both the SSRC and the
/// creation generation must match, so a stale worker exit never reaps a newer
/// channel that reused the same SSRC.
fn finished_channel_index(channels: &[ChannelHandle], ssrc: u32, generation: u64) -> Option<usize> {
    channels
        .iter()
        .position(|c| c.owns_finished(ssrc, generation))
}

fn radiod_rtcp_enabled(dict: &Dictionary) -> bool {
    dict.get("global", "rtcp")
        .map(crate::config::parse_bool)
        .unwrap_or(false)
}

fn local_hostname() -> String {
    let mut buf = [0u8; 256];
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if r != 0 {
        return "localhost".into();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}
