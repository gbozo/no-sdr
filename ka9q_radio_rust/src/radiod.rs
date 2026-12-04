//! The `radiod` daemon: front-end reader, multichannel downconversion,
//! demodulation, RTP output, status beacons and command channel.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use num_complex::Complex32;
use rayon::prelude::*;

use crate::channel::{dynamic_config, ChannelCommand, ChannelRuntime, CommandPacket};
use crate::config::{parse_number, Dictionary};
use crate::dsp::filter::{FilterInput, InputFrame};
use crate::frontend::{create_source, FrontendConfig, Source};
use crate::modes::{builtin_presets, load_presets, make_maddr, ChannelConfig, CHANNEL_KEYS};
use crate::multicast::{parse_dest, UdpReceiver, UdpSender};
use crate::rawdecoders::RawDecoders;
use crate::status::{
    encode_channel_status, encode_frontend_status, ChannelStatus, DemodType, FrontendStatus,
};
use crate::util::{gps_time_ns, power2dB};
use crate::{Error, Result, DEFAULT_MCAST_PORT, DEFAULT_STAT_PORT, PKTSIZE};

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

pub struct DynamicChannel {
    pub runtime: ChannelRuntime,
    pub update_counter: i32,
}

/// A running radiod instance.
pub struct Radiod {
    cfg: RadiodConfig,
    dict: Dictionary,
    preset_table: Dictionary,
    source: Box<dyn Source>,
    input: FilterInput,
    frontend: FrontendStatus,
    frontend_cfg: FrontendConfig,
    channels: Vec<DynamicChannel>,
    template: ChannelConfig,
    status_addr: SocketAddr,
    status_sender: Option<UdpSender>,
    cmd_rx: Option<Receiver<CommandPacket>>,
    running: Arc<AtomicBool>,
    next_ssrc: u32,
    block_index: u64,
    last_status: Instant,
    last_frontend_status: Instant,
    raw_decoders: Option<RawDecoders>,
    last_decoder_poll: Instant,
    iface: Option<String>,
}

impl Radiod {
    pub fn new(cfg: RadiodConfig) -> Result<Self> {
        let dict = Dictionary::load_with_dropins(&cfg.config_file)?;
        let blocktime = dict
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
            .get("global", "mode-file")
            .or_else(|| dict.get("global", "presets"))
            .map(PathBuf::from);
        let preset_table = load_presets(preset_path.as_deref());

        let mut frontend_cfg = FrontendConfig::from_dictionary(&dict)?;
        if cfg.demo {
            frontend_cfg.hardware = "sig_gen".into();
        }
        let source = create_source(&frontend_cfg)?;

        // Fundamental FFT block length.  Align to a multiple of 8 so the
        // common output rates divide it evenly.
        let mut l = (source.sample_rate() * blocktime).round() as usize;
        l = ((l + 7) / 8) * 8;
        l = l.max(64);
        let input = FilterInput::new(l, source.sample_rate(), overlap);

        let mut frontend = FrontendStatus {
            description: frontend_cfg.description.clone(),
            samprate: source.sample_rate(),
            frequency: source.frequency(),
            calibrate: frontend_cfg.calibrate,
            isreal: source.is_real(),
            bitspersample: source.bits_per_sample() as i32,
            min_if: -(source.sample_rate() as f32 / 2.0),
            max_if: source.sample_rate() as f32 / 2.0,
            filter_blocksize: input.block_len as i32,
            filter_fir_length: input.impulse_len as i32,
            ..Default::default()
        };
        frontend.if_power = 0.0;

        let status_spec = dict.get_string("global", "status", "radiod.local");
        let status_addr = parse_dest(status_spec, DEFAULT_MCAST_PORT).or_else(|_| {
            let ip = std::net::Ipv4Addr::from(make_maddr(status_spec));
            Ok::<_, Error>(SocketAddr::new(ip.into(), DEFAULT_MCAST_PORT))
        })?;
        frontend.metadata_dest = Some(status_addr);
        let status_sender =
            UdpSender::new(status_addr, 0, true, frontend_cfg.iface.as_deref()).ok();

        // Build the template from [global] settings, including the global preset.
        let mut template = ChannelConfig::default();
        template.name = "template".into();
        if let Some(mode) = dict
            .get("global", "mode")
            .or_else(|| dict.get("global", "preset"))
        {
            if preset_table.section(mode).is_some() {
                template.apply_section(&preset_table, mode, blocktime);
            }
        }
        template.apply_section(&dict, "global", blocktime);
        template.freq = frontend.frequency;

        let mut radiod = Self {
            cfg,
            dict,
            preset_table,
            source,
            input,
            frontend,
            frontend_cfg,
            channels: Vec::new(),
            template,
            status_addr,
            status_sender,
            cmd_rx: None,
            running: Arc::new(AtomicBool::new(true)),
            next_ssrc: 1,
            block_index: 0,
            last_status: Instant::now(),
            last_frontend_status: Instant::now(),
            raw_decoders: None,
            last_decoder_poll: Instant::now(),
            iface: None,
        };
        radiod.iface = radiod.frontend_cfg.iface.clone();
        radiod.raw_decoders = RawDecoders::new(&radiod.dict, "radiod")?;
        radiod.load_static_channels()?;
        // Pre-warm FFT plans for the shared input and every channel output.
        let mut sizes = vec![radiod.input.points];
        sizes.extend(radiod.channels.iter().map(|c| c.runtime.filter.out_points));
        if let Some(path) = dict_path(&radiod.dict, "wisdom-file") {
            crate::dsp::fft::prewarm_from_file(&path);
        }
        let n = crate::dsp::fft::prewarm(&sizes);
        if radiod.cfg.verbose > 0 {
            eprintln!("pre-warmed {n} FFT plans");
        }
        radiod.start_control()?;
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
            let cfg = ChannelConfig::from_section(
                &self.dict,
                &section,
                Some(&presets),
                self.cfg.blocktime,
                &self.template,
            );
            if cfg.disable {
                continue;
            }
            let freqs: Vec<f64> = sec
                .get("freq")
                .map(crate::config::parse_freq_list)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec![cfg.freq.max(self.frontend.frequency)]);
            for (i, freq) in freqs.into_iter().enumerate() {
                let mut c = cfg.clone();
                c.freq = freq;
                c.name = if i == 0 {
                    section.clone()
                } else {
                    format!("{section}-{i}")
                };
                if c.data.is_none() {
                    let global = self.dict.get_string("global", "data", "");
                    if !global.is_empty() {
                        c.data = Some(if i == 0 {
                            global.to_string()
                        } else {
                            format!("{global}-{i}")
                        });
                    } else {
                        c.data = Some(format!("{}.local", c.name.replace(' ', "-")));
                    }
                }
                c.resolve_dest(crate::DEFAULT_RTP_PORT);
                let ssrc = self.alloc_ssrc(&c.name, c.freq);
                self.add_channel(c, ssrc)?;
                count += 1;
            }
        }
        if count == 0 {
            let mut c = self.template.clone();
            c.name = "default".into();
            c.freq = self.frontend.frequency;
            c.demod = DemodType::Linear;
            c.low = -5000.0;
            c.high = 5000.0;
            c.samprate = 12_000;
            c.data = Some("default.local".into());
            c.resolve_dest(crate::DEFAULT_RTP_PORT);
            let ssrc = self.alloc_ssrc(&c.name, c.freq);
            self.add_channel(c, ssrc)?;
        }
        Ok(())
    }

    fn alloc_ssrc(&mut self, name: &str, freq: f64) -> u32 {
        let mut h = 0x811c_9dc5u32;
        for b in name.bytes().chain((freq.round() as i64).to_le_bytes()) {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        if h == 0 || h == u32::MAX {
            h = self.next_ssrc;
        }
        while self.channels.iter().any(|c| c.runtime.ssrc == h) {
            h = h.wrapping_add(1);
        }
        self.next_ssrc = h.wrapping_add(1);
        h
    }

    fn add_channel(&mut self, cfg: ChannelConfig, ssrc: u32) -> Result<()> {
        let rt = ChannelRuntime::new(
            cfg,
            ssrc,
            &self.input,
            self.cfg.blocktime,
            &self.frontend,
            self.iface.as_deref(),
        )?;
        self.channels.push(DynamicChannel {
            runtime: rt,
            update_counter: 0,
        });
        Ok(())
    }

    fn start_control(&mut self) -> Result<()> {
        // The command socket joins the status multicast group on the control
        // port.  Commands are simply datagrams sent there.
        let group = self.status_addr;
        let mut recv = match UdpReceiver::join(group, self.iface.as_deref()) {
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
                self.iface.as_deref(),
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

    pub fn frontend_status(&self) -> &FrontendStatus {
        &self.frontend
    }

    pub fn channels(&self) -> &[DynamicChannel] {
        &self.channels
    }

    fn send_frontend_status(&self, dest: Option<SocketAddr>) {
        let packet = encode_frontend_status(&self.frontend);
        if let Some(dst) = dest {
            if let Some(s) = &self.status_sender {
                let _ = s.send_to(&packet, &dst);
            }
        } else if let Some(s) = &self.status_sender {
            let _ = s.send(&packet);
        }
    }

    fn send_channel_status(&self, ch: &ChannelRuntime, dest: Option<SocketAddr>) {
        let status = ch.status(&self.frontend);
        let packet = encode_channel_status(&self.frontend, &status);
        if let Some(dst) = dest {
            if let Some(s) = &self.status_sender {
                let _ = s.send_to(&packet, &dst);
            }
            if let Some(s) = &ch.status_out {
                let _ = s.send_to(&packet, &dst);
            }
        } else {
            if let Some(s) = &ch.status_out {
                let _ = s.send(&packet);
            }
            if let Some(s) = &self.status_sender {
                let mut sa = self.status_addr;
                sa.set_port(DEFAULT_STAT_PORT);
                let _ = s.send_to(&packet, &sa);
            }
        }
    }

    fn handle_command(&mut self, pkt: CommandPacket) -> Result<()> {
        if pkt.is_poll {
            match pkt.ssrc {
                0 => self.send_frontend_status(Some(pkt.source)),
                0xffff_ffff => {
                    let mut packets = Vec::new();
                    for ch in &mut self.channels {
                        ch.runtime.tag = pkt.tag;
                        packets.push(encode_channel_status(
                            &self.frontend,
                            &ch.runtime.status(&self.frontend),
                        ));
                    }
                    if let Some(s) = &self.status_sender {
                        for p in packets {
                            let _ = s.send_to(&p, &pkt.source);
                        }
                    }
                    self.send_frontend_status(Some(pkt.source));
                }
                ssrc => {
                    let packet = self
                        .channels
                        .iter_mut()
                        .find(|c| c.runtime.ssrc == ssrc)
                        .map(|ch| {
                            ch.runtime.tag = pkt.tag;
                            encode_channel_status(
                                &self.frontend,
                                &ch.runtime.status(&self.frontend),
                            )
                        });
                    if let Some(p) = packet {
                        if let Some(s) = &self.status_sender {
                            let _ = s.send_to(&p, &pkt.source);
                        }
                    } else {
                        self.create_dynamic(pkt.ssrc, &pkt)?;
                    }
                }
            }
            return Ok(());
        }
        let ssrc = pkt.ssrc;
        let exists = self.channels.iter().any(|c| c.runtime.ssrc == ssrc);
        if !exists && ssrc != 0 && ssrc != u32::MAX {
            self.create_dynamic(ssrc, &pkt)?;
        }
        if ssrc == 0 {
            for cmd in pkt.commands {
                if let ChannelCommand::SetFirstLo(f) = cmd {
                    let actual = self.source.tune(f)?;
                    self.frontend.frequency = actual;
                    for ch in &mut self.channels {
                        ch.runtime.cfg.freq = ch
                            .runtime
                            .cfg
                            .freq
                            .max(actual - self.source.sample_rate() / 2.0);
                    }
                }
            }
            return Ok(());
        }
        // Retune the front end before touching channel state if any command
        // asks for a frequency outside the current passband.
        if let Some(f) = pkt.commands.iter().find_map(|c| match c {
            ChannelCommand::SetFrequency(f) => Some(*f),
            _ => None,
        }) {
            let half = self.source.sample_rate() / 2.0;
            if (f - self.frontend.frequency).abs() > half * 0.9 {
                let actual = self.source.tune(f)?;
                self.frontend.frequency = actual;
            }
        }
        let mut restart = Vec::new();
        let mut reply = None;
        for (i, ch) in self.channels.iter_mut().enumerate() {
            if ch.runtime.ssrc != ssrc {
                continue;
            }
            ch.runtime.tag = pkt.tag;
            ch.runtime.packets_in += 1;
            ch.runtime.clocktime = gps_time_ns() as i64;
            for cmd in pkt.commands.clone() {
                if let ChannelCommand::SetPreset(name) = &cmd {
                    let table = self.preset_table.clone();
                    if table.section(name).is_some() {
                        ch.runtime
                            .cfg
                            .apply_section(&table, name, self.cfg.blocktime);
                        ch.runtime.cfg.apply_demod_defaults();
                        restart.push(i);
                        continue;
                    }
                }
                let should_restart = ch.runtime.apply(cmd, &self.input, self.cfg.blocktime);
                if should_restart {
                    restart.push(i);
                }
            }
            reply = Some(encode_channel_status(
                &self.frontend,
                &ch.runtime.status(&self.frontend),
            ));
            break;
        }
        if let Some(p) = reply {
            if let Some(s) = &self.status_sender {
                let _ = s.send_to(&p, &pkt.source);
            }
        }
        for i in restart {
            let Some(ch) = self.channels.get(i) else {
                continue;
            };
            let config = ch.runtime.cfg.clone();
            let ssrc = ch.runtime.ssrc;
            let tag = ch.runtime.tag;
            let packets_in = ch.runtime.packets_in;
            let mut fresh = ChannelRuntime::new(
                config,
                ssrc,
                &self.input,
                self.cfg.blocktime,
                &self.frontend,
                self.iface.as_deref(),
            )?;
            fresh.tag = tag;
            fresh.packets_in = packets_in;
            self.channels[i].runtime = fresh;
        }
        Ok(())
    }

    fn create_dynamic(&mut self, ssrc: u32, pkt: &CommandPacket) -> Result<()> {
        let mut template = self.template.clone();
        if let Some(p) = self.dict.get("global", "mode") {
            if self.preset_table.section(p).is_some() {
                template.apply_section(&self.preset_table, p, self.cfg.blocktime);
            }
        }
        let mut cfg = dynamic_config(&self.dict, ssrc, &template, self.cfg.blocktime);
        cfg.freq = self.frontend.frequency;
        for cmd in &pkt.commands {
            if let ChannelCommand::SetFrequency(f) = cmd {
                cfg.freq = *f;
            }
            if let ChannelCommand::SetPreset(p) = cmd {
                if self.preset_table.section(p).is_some() {
                    let cl = self.preset_table.clone();
                    cfg.apply_section(&cl, p, self.cfg.blocktime);
                }
            }
        }
        if cfg.dest.is_none() {
            cfg.data = Some(format!("ssrc-{ssrc:08x}.local"));
            cfg.resolve_dest(crate::DEFAULT_RTP_PORT);
        }
        let runtime = ChannelRuntime::new(
            cfg,
            ssrc,
            &self.input,
            self.cfg.blocktime,
            &self.frontend,
            self.iface.as_deref(),
        )?;
        self.channels.push(DynamicChannel {
            runtime,
            update_counter: 0,
        });
        Ok(())
    }

    /// Run until an error or a shutdown request.
    pub fn run(&mut self) -> Result<()> {
        self.send_frontend_status(None);
        let mut readbuf = vec![Complex32::new(0.0, 0.0); 16384];
        let pace_start = Instant::now();
        let mut paced_samples = 0u64;
        let sample_rate = self.source.sample_rate().max(1.0);
        while self.running.load(Ordering::Relaxed) {
            let n = match self.source.read(&mut readbuf) {
                Ok(0) => {
                    // End of file or transient timeout; avoid a hot spin.
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Ok(n) => n,
                Err(e) => return Err(e),
            };
            // Real front ends already deliver Q = 0 from the source wrapper.
            self.frontend.samples += n as u64;
            if let Some(raw) = &self.raw_decoders {
                let mut raw_iq = Vec::with_capacity(n * 2);
                for z in &readbuf[..n] {
                    raw_iq.push(((z.re.clamp(-1.0, 1.0) * 127.5) + 127.5) as u8);
                    raw_iq.push(((z.im.clamp(-1.0, 1.0) * 127.5) + 127.5) as u8);
                }
                raw.push(
                    self.frontend.frequency,
                    self.source.sample_rate() as u32,
                    &raw_iq,
                );
            }
            if n > 0 {
                let p = readbuf[..n].iter().map(|z| z.norm_sqr()).sum::<f32>() / n as f32;
                if self.frontend.if_power.is_finite() {
                    self.frontend.if_power += 0.1 * (p - self.frontend.if_power);
                } else {
                    self.frontend.if_power = p;
                }
            }
            paced_samples += n as u64;
            if self.cfg.demo || self.frontend_cfg.hardware == "sig_gen" {
                let target = Duration::from_secs_f64(paced_samples as f64 / sample_rate);
                let elapsed = pace_start.elapsed();
                if target > elapsed {
                    std::thread::sleep(target - elapsed);
                }
            }
            let frames: Vec<InputFrame> = self.input.push(&readbuf[..n]);
            for frame in &frames {
                self.block_index += 1;
                // Drain commands at block rate.
                while let Some(pkt) = self.cmd_rx.as_ref().and_then(|r| r.try_recv().ok()) {
                    if let Err(e) = self.handle_command(pkt) {
                        if self.cfg.verbose > 0 {
                            eprintln!("command error: {e}");
                        }
                    }
                }
                let mut removals = Vec::new();
                let mut statuses = Vec::new();
                for (i, dch) in self.channels.iter_mut().enumerate() {
                    if let Ok(Some(samples)) =
                        dch.runtime
                            .process(frame, self.frontend.frequency, &self.input)
                    {
                        let silent = dch.runtime.silence;
                        if let Err(e) = dch.runtime.send(&samples, silent) {
                            if self.cfg.verbose > 0 {
                                eprintln!("send error on {:08x}: {e}", dch.runtime.ssrc);
                            }
                        }
                    }
                    dch.update_counter += 1;
                    if dch.update_counter >= dch.runtime.update.max(1) {
                        dch.update_counter = 0;
                        statuses.push(encode_channel_status(
                            &self.frontend,
                            &dch.runtime.status(&self.frontend),
                        ));
                    }
                    if dch.runtime.deleted {
                        removals.push(i);
                    } else if dch.runtime.lifetime > 0 {
                        dch.runtime.lifetime -= 1;
                        if dch.runtime.lifetime == 0 {
                            removals.push(i);
                        }
                    }
                }
                for packet in statuses {
                    if let Some(s) = &self.status_sender {
                        let mut sa = self.status_addr;
                        sa.set_port(DEFAULT_STAT_PORT);
                        let _ = s.send_to(&packet, &sa);
                    }
                }
                for i in removals.into_iter().rev() {
                    self.channels.remove(i);
                }
            }
            if self.last_frontend_status.elapsed() >= Duration::from_secs(1) {
                self.last_frontend_status = Instant::now();
                self.send_frontend_status(None);
            }
            if self.last_decoder_poll.elapsed() >= Duration::from_secs(1) {
                self.last_decoder_poll = Instant::now();
                if let Some(raw) = &mut self.raw_decoders {
                    for value in raw.poll() {
                        let mode = value.get("mode").and_then(|v| v.as_str()).unwrap_or("?");
                        let text = value
                            .get("text")
                            .or_else(|| value.get("callsign"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if !text.is_empty() {
                            eprintln!("decoder {mode}: {text}");
                        } else if self.cfg.verbose > 0 {
                            eprintln!("decoder {mode}: {value}");
                        }
                    }
                }
            }
        }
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
                (
                    c.runtime.ssrc,
                    c.runtime.cfg.name.clone(),
                    c.runtime.cfg.freq,
                    c.runtime.cfg.demod,
                )
            })
            .collect()
    }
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
}

fn dict_path(dict: &Dictionary, key: &str) -> Option<std::path::PathBuf> {
    dict.get("global", key).map(std::path::PathBuf::from)
}
