//! `packetd` — decode 1200 baud AFSK AX.25 from PCM RTP and re-multicast the
//! frames as RTP AX.25.
//!
//! Each input SSRC keeps its own demodulator, output SSRC, sequence number and
//! timestamp, as `packetd.c` does.  The input sample rate comes from the RTP
//! payload map (learned from radiod status beacons), and a status beacon can
//! also supply the PCM input group when `--status-in` is used instead of
//! `--pcm-in`.  RTP timestamp gaps are padded with silence (capped like the C
//! tool) before the AFSK demodulator.
//!
//! `--name` and `--tos` behave like the C options (Avahi service name and IP
//! TOS), and `--rtcp`/`--sap` add RTCP reports and SAP/SDP announcements for
//! the AX.25 output.  While `--rtcp` is active packetd also acts as an RTCP
//! receiver: it sends receiver reports for each input SSRC to that input
//! group's RTCP port, listens for receiver reports about its own AX.25 output,
//! and sends a BYE whenever an output session ends (retune, idle expiry or
//! shutdown).  When status beacons retune a channel, that channel's decoder
//! session is reset and abandoned auto-joined PCM groups are left (their
//! sockets are closed).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::process::exit;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ka9q_radio::afsk::AfskBank;
use ka9q_radio::audio::stereo_to_mono;
use ka9q_radio::ax25::Ax25Frame;
use ka9q_radio::multicast::{parse_dest, set_default_tos, UdpReceiver, UdpSender};
use ka9q_radio::netaudio::{gap_silence, AudioStream, MAX_GAP_FRAMES};
use ka9q_radio::report::{
    local_hostname, parse_rtcp_compound, publish_avahi, rtcp_bye, rtcp_compound,
    rtcp_receiver_report, sap_destination, sap_packet, sap_start_time, AvahiService, RtcpPacket,
    RtcpReceiverStats, RtcpReport, SapMedia, SapMediaKind, SapSession, AX25_SERVICE,
};
use ka9q_radio::rtp::{RtcpReceiverReport, RtpSender, AX25_PT};
use ka9q_radio::status::{decode_status, ChannelStatus, FrontendStatus, PacketType};
use ka9q_radio::util::{gps_time_ns, unix_time_ns};
use ka9q_radio::DEFAULT_RTCP_PORT;

/// C `AL`: one 20 ms processing block.
const AFSK_BLOCK_MS: u32 = 20;
/// `packetd.c`'s `pad = 5`: flush the analytic filter with five 20 ms zero
/// blocks after the squelch closes.
const AFSK_PAD_BLOCKS: usize = 5;
/// C checks the last 100 samples of a block for squelch-close silence.
const SQUELCH_ZERO_TAIL: usize = 100;
/// Upper bound on packets drained from one stream per pass, so a busy input
/// cannot starve the others.
const DRAIN_BUDGET: usize = 64;
/// C `Mcast_ttl = 10` (very low intensity output).
const DEFAULT_TTL: u8 = 10;
/// Drop per-SSRC state that has been silent this long.
const SESSION_IDLE: Duration = Duration::from_secs(600);

/// Samples in one `AFSK_BLOCK_MS` block at `rate`.
fn block_samples(rate: u32) -> usize {
    (rate as usize / (1000 / AFSK_BLOCK_MS) as usize).max(1)
}

/// `true` when the tail of a block is the zero run `packetd.c` uses to detect
/// a closed squelch (`for (i = AL-100; i < AL; i++) nonzero |= samples[i]`).
fn ends_in_silence(block: &[f32]) -> bool {
    let tail = block.len().min(SQUELCH_ZERO_TAIL);
    tail > 0 && block[block.len() - tail..].iter().all(|s| *s == 0.0)
}

fn usage() {
    eprintln!(
        "packetd {}\n\
         usage: packetd [options] -I PCM_GROUP... -R AX25_GROUP\n\
           -I, --pcm-in GROUP    input PCM multicast group (repeatable)\n\
           -S, --status-in GROUP status group used to discover the PCM group\n\
           -R, --ax25-out GROUP  output AX.25 RTP group\n\
           --rate HZ             fallback input sample rate (default 24000)\n\
           -A, --iface IFACE     network interface\n\
           -T, --ttl N           output TTL (default {DEFAULT_TTL})\n\
           -p, --tos N           IP type-of-service byte\n\
           -N, --name NAME       RTCP/SAP session name (default: program name)\n\
           --rtcp                send RTCP SR/RR reports and BYE\n\
           --sap                 announce the AX.25 output with SAP/SDP\n\
           --no-avahi            do not advertise _ax25._udp via Avahi\n\
           --static              write static Avahi records instead of publishing\n\
           -v, --verbose         print decoded frames\n",
        ka9q_radio::VERSION
    );
}

/// Samples the sender skipped between two packets of one SSRC.
///
/// `None` means the packet is a duplicate or arrived out of order and should
/// be dropped (matching `rtp_process()`'s negative return in the C tool).  A
/// marker bit resets the accounting, so the first packet after a stream
/// restart is never padded.
fn gap_frames(
    primed: bool,
    last_ts: u32,
    last_spp: u32,
    ts: u32,
    spp: u32,
    marker: bool,
) -> Option<u32> {
    if !primed || marker || spp == 0 {
        return Some(0);
    }
    let delta = ts.wrapping_sub(last_ts) as i32;
    if delta <= 0 {
        return None;
    }
    let gap = delta - last_spp as i32;
    Some(if gap > 0 { gap as u32 } else { 0 })
}

struct Session {
    bank: AfskBank,
    rate: u32,
    channels: u8,
    sender: RtpSender,
    primed: bool,
    last_ts: u32,
    last_spp: u32,
    last_seen: Instant,
    /// GPS/Unix wall clock when this output session started (RTCP epoch).
    start_gps_ns: u64,
    /// RTP payload bytes emitted (C counts payload bytes in RTCP, not the
    /// packet headers).
    payload_bytes: u64,
    /// Input not yet long enough to form one 20 ms processing block.
    pending: Vec<f32>,
    /// A squelch-close zero run is already being flushed, so the bank is not
    /// padded again on every block while the squelch stays closed.
    silent: bool,
}

impl Session {
    fn new(ssrc: u32, rate: u32, channels: u8) -> Self {
        let mut sender = RtpSender::new(ssrc, AX25_PT);
        // C starts each output session at sequence/timestamp zero.
        sender.prime(0);
        Self {
            bank: AfskBank::new(rate.max(1000)),
            rate: rate.max(1000),
            channels,
            sender,
            primed: false,
            last_ts: 0,
            last_spp: 0,
            last_seen: Instant::now(),
            start_gps_ns: gps_time_ns(),
            payload_bytes: 0,
            pending: Vec::new(),
            silent: false,
        }
    }

    /// Feed mono audio in 20 ms blocks.  This mirrors `packetd.c`'s
    /// `decode_task()`: a block whose last 100 samples are zero means the
    /// squelch closed, and the analytic filter is flushed with five zero
    /// blocks so the tail of the last frame can still be decoded.
    fn feed(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        let block = block_samples(self.rate);
        self.pending.extend_from_slice(samples);
        let mut frames = Vec::new();
        while self.pending.len() >= block {
            let chunk: Vec<f32> = self.pending.drain(..block).collect();
            let silent = ends_in_silence(&chunk);
            frames.extend(self.bank.push_samples_full(&chunk));
            if silent {
                if !self.silent {
                    self.pad(&mut frames);
                    self.silent = true;
                }
            } else {
                self.silent = false;
            }
        }
        frames
    }

    /// Feed a discontinuous stretch of input (an RTP timestamp gap).  The
    /// caller supplies the zero fill; after it is processed the filter tail
    /// is always flushed, so a frame that ends at the gap boundary decodes.
    fn feed_gap(&mut self, silence: &[f32]) -> Vec<Vec<u8>> {
        let mut frames = self.feed(silence);
        if !self.silent {
            // A short gap may not complete the pending 20 ms block.  Finish
            // it with zeros so the samples from before the discontinuity are
            // flushed through the filters instead of waiting for the next
            // packet.
            let block = block_samples(self.rate);
            let need = block.saturating_sub(self.pending.len());
            if need > 0 {
                frames.extend(self.feed(&vec![0.0f32; need]));
            }
            if !self.silent {
                self.pad(&mut frames);
                self.silent = true;
            }
        }
        frames
    }

    /// Push the C tool's five 20 ms zero blocks through the AFSK filters.
    fn pad(&mut self, frames: &mut Vec<Vec<u8>>) {
        let zeros = vec![0.0f32; block_samples(self.rate) * AFSK_PAD_BLOCKS];
        frames.extend(self.bank.push_samples_full(&zeros));
    }
}

/// A status beacon that advertises a PCM output for one channel SSRC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StatusEvent {
    ssrc: u32,
    dest: SocketAddr,
    rate: u32,
}

/// Decide whether an auto-joined input group can be left after a retune.
/// Command-line groups and groups still announced by another channel stay.
fn should_unjoin(explicit: bool, still_announced: bool) -> bool {
    !explicit && !still_announced
}

/// Outcome of a status-driven PCM join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JoinOutcome {
    Joined,
    AlreadyJoined,
    Failed,
}

/// Join one PCM input group discovered from a status beacon.
///
/// The group is inserted before the join so concurrent status beacons for the
/// same destination are deduplicated, but a failed join removes it again:
/// otherwise the beacon that announced it would be skipped forever and the
/// input would never be retried.
fn join_status_input(
    groups: &mut HashSet<SocketAddr>,
    streams: &mut Vec<AudioStream>,
    dest: SocketAddr,
    iface: Option<&str>,
    rate: u32,
    last_error: &mut Option<(String, Instant)>,
) -> JoinOutcome {
    if !groups.insert(dest) {
        return JoinOutcome::AlreadyJoined;
    }
    if let Some(name) = iface {
        if name != "lo"
            && !std::path::Path::new(&format!("/sys/class/net/{name}")).exists()
        {
            groups.remove(&dest);
            note_error(last_error, format!("interface {name} does not exist"));
            return JoinOutcome::Failed;
        }
    }
    match AudioStream::join(dest, iface, rate, 1) {
        Ok(stream) => {
            // Every input is drained with try_recv() in the main loop; a quiet
            // stream must never block the others.
            if let Err(e) = stream.set_nonblocking(true) {
                note_error(last_error, format!("non-blocking input {dest}: {e}"));
            }
            streams.push(stream);
            JoinOutcome::Joined
        }
        Err(e) => {
            groups.remove(&dest);
            note_error(last_error, format!("joining {dest}: {e}"));
            JoinOutcome::Failed
        }
    }
}

/// Listen for status beacons and report channels that advertise a PCM output.
fn spawn_status_listener(
    group: SocketAddr,
    iface: Option<String>,
) -> Option<mpsc::Receiver<StatusEvent>> {
    let recv = UdpReceiver::join(group, iface.as_deref()).ok()?;
    let _ = recv.set_read_timeout(Some(Duration::from_millis(500)));
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("packetd status".into())
        .spawn(move || {
            let mut buf = [0u8; ka9q_radio::PKTSIZE];
            loop {
                match recv.recv(&mut buf) {
                    Ok((n, _)) => {
                        let pkt = &buf[..n];
                        if pkt.first() != Some(&(PacketType::Status as u8)) {
                            continue;
                        }
                        let mut frontend = FrontendStatus::default();
                        let mut channel = ChannelStatus::default();
                        if decode_status(pkt, &mut frontend, &mut channel).is_err() {
                            continue;
                        }
                        if let Some(dest) = channel.output_dest {
                            if channel.output_samprate > 0 {
                                let ev = StatusEvent {
                                    ssrc: channel.ssrc,
                                    dest,
                                    rate: channel.output_samprate as u32,
                                };
                                if tx.send(ev).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut => {}
                    Err(e) => {
                        eprintln!("packetd: status receive: {e}");
                        break;
                    }
                }
            }
        })
        .ok()?;
    Some(rx)
}

fn note_error(last: &mut Option<(String, Instant)>, msg: String) {
    let now = Instant::now();
    let show = match last {
        Some((previous, at)) => {
            *previous != msg || now.duration_since(*at) > Duration::from_secs(5)
        }
        None => true,
    };
    if show {
        eprintln!("packetd: {msg}");
        *last = Some((msg, now));
    }
}

/// Host name used in the Avahi service record: strip the optional
/// `,interface` and `:port` suffixes from an output group specification.
fn avahi_dns_name(spec: &str, fallback: &str) -> String {
    let host = spec.split(',').next().unwrap_or(spec).trim();
    let host = if host.starts_with('[') {
        host.to_string()
    } else {
        match host.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() && port.parse::<u16>().is_ok() => {
                host.to_string()
            }
            _ => host.to_string(),
        }
    };
    if host.is_empty() {
        fallback.to_string()
    } else {
        host
    }
}

/// Drop output sessions, sending a single compound RTCP BYE for the ones that
/// had emitted packets.  The C tools never end a session; this is what lets an
/// RTCP listener distinguish a retune or expiry from a stalled stream.
fn end_sessions(
    sessions: &mut HashMap<u32, Session>,
    rtcp: Option<&UdpSender>,
    ssrcs: &[u32],
    last_error: &mut Option<(String, Instant)>,
) {
    let ended: Vec<u32> = ssrcs
        .iter()
        .copied()
        .filter(|ssrc| sessions.contains_key(ssrc))
        .collect();
    if ended.is_empty() {
        return;
    }
    if let Some(out) = rtcp {
        if let Err(e) = out.send(&rtcp_bye(&ended)) {
            note_error(last_error, format!("RTCP BYE send: {e}"));
        }
    }
    for ssrc in ended {
        sessions.remove(&ssrc);
    }
}

/// Receiver statistics for one input SSRC, tagged with the RTCP destination
/// (the input group's port 5005, or the sender's address when unicast).
struct InputReport {
    rtcp_dest: SocketAddr,
    stats: RtcpReceiverStats,
}

/// Last RTCP receiver report for one of our AX.25 output SSRCs.
#[derive(Debug, Clone, Copy)]
struct ReceiverFeedback {
    /// RTCP SSRC of the remote endpoint that sent the report.
    remote_ssrc: u32,
    report: RtcpReceiverReport,
    at: Instant,
}

/// Receiver report blocks carried by an RTCP segment.  Both a standalone RR
/// and the optional report blocks in an SR describe reception of our output.
fn receiver_reports(packet: &RtcpPacket) -> Vec<(u32, RtcpReceiverReport)> {
    match packet {
        RtcpPacket::ReceiverReport { ssrc, receivers } => {
            receivers.iter().map(|rr| (*ssrc, *rr)).collect()
        }
        RtcpPacket::SenderReport { report, receivers } => {
            receivers.iter().map(|rr| (report.ssrc, *rr)).collect()
        }
        _ => Vec::new(),
    }
}

/// Record the receiver reports in a parsed compound RTCP datagram.  Reports
/// are keyed by (reported output SSRC, remote reporter SSRC), so several
/// listeners of the same AX.25 stream are tracked independently.
fn note_receiver_feedback(
    packets: &[RtcpPacket],
    feedback: &mut HashMap<(u32, u32), ReceiverFeedback>,
    verbose: bool,
) {
    let now = Instant::now();
    for packet in packets {
        for (remote_ssrc, report) in receiver_reports(packet) {
            feedback.insert(
                (report.ssrc, remote_ssrc),
                ReceiverFeedback {
                    remote_ssrc,
                    report,
                    at: now,
                },
            );
            if verbose {
                eprintln!(
                    "packetd: RTCP RR from {remote_ssrc:08x} for {:08x}: \
                     loss {}/256 ({} packets), jitter {}",
                    report.ssrc, report.lost_fraction, report.lost_packets, report.jitter
                );
            }
        }
    }
}

fn main() {
    let mut inputs = Vec::new();
    let mut status_in = None;
    let mut output = None;
    let mut rate = 24_000u32;
    let mut iface = None;
    let mut ttl = DEFAULT_TTL;
    let mut verbose = false;
    let mut tos: Option<i32> = None;
    let mut name: Option<String> = None;
    let mut rtcp = false;
    let mut sap = false;
    let mut avahi = true;
    let mut static_avahi = false;
    let program = std::env::args().next().unwrap_or_else(|| "packetd".into());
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
                println!("packetd {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-I" | "--pcm-in" => inputs.push(need()),
            "-S" | "--status-in" => status_in = Some(need()),
            "-R" | "--ax25-out" => output = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "-A" | "--iface" => iface = Some(need()),
            "-T" | "--ttl" => ttl = need().parse().unwrap_or(ttl),
            "-p" | "--tos" | "--iptos" | "--ip-tos" => {
                tos = need().parse::<i32>().ok();
            }
            "-N" | "--name" => name = Some(need()),
            "--rtcp" => rtcp = true,
            "--sap" => sap = true,
            "--avahi" | "--advertise" => avahi = true,
            "--no-avahi" | "--no-advertise" => avahi = false,
            "--static" => static_avahi = true,
            "-v" | "--verbose" => verbose = true,
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => inputs.push(a),
        }
    }
    let Some(output) = output else {
        eprintln!("packetd: --ax25-out is required");
        exit(2);
    };
    if inputs.is_empty() && status_in.is_none() {
        eprintln!("packetd: at least one --pcm-in or --status-in is required");
        exit(2);
    }
    if let Some(tos) = tos {
        set_default_tos(tos);
    }
    let name = name.unwrap_or(program);
    let hostname = local_hostname();
    let out_dest: SocketAddr = parse_dest(&output, 5004).unwrap_or_else(|e| {
        eprintln!("packetd: {e}");
        exit(1)
    });
    // Advertise the AX.25 RTP output as _ax25._udp.  Upstream packetd does
    // this unconditionally; keep it best-effort here so a host without the
    // Avahi CLI tools still runs.
    let avahi_name = avahi_dns_name(&output, &hostname);
    let avahi_txt = vec![
        format!("pcm-source={}", inputs.join(",")),
        format!("pid={}", std::process::id()),
        format!("source={hostname}"),
    ];
    let _advertisement = if avahi {
        let service = AvahiService {
            name: &name,
            service_type: AX25_SERVICE,
            port: out_dest.port(),
            dns_name: &avahi_name,
            address: out_dest.ip().is_multicast().then_some(out_dest.ip()),
            txt: &avahi_txt,
        };
        match publish_avahi(&service, static_avahi) {
            Ok(adv) => {
                if verbose {
                    for warning in &adv.warnings {
                        eprintln!("packetd: {warning}");
                    }
                }
                Some(adv)
            }
            Err(e) => {
                eprintln!("packetd: Avahi advertisement: {e}");
                None
            }
        }
    } else {
        None
    };
    let sender = UdpSender::new(out_dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("packetd: {e}");
        exit(1)
    });
    let rtcp_sender = if rtcp {
        let mut dest = out_dest;
        dest.set_port(DEFAULT_RTCP_PORT);
        Some(
            UdpSender::new(dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
                eprintln!("packetd: RTCP socket: {e}");
                exit(1)
            }),
        )
    } else {
        None
    };
    // Listen for RTCP receiver reports from consumers of the AX.25 output.
    // RTCP is only joinable for a multicast destination; best effort, since
    // sending SRs still works without feedback.
    let rtcp_listener = if rtcp && out_dest.ip().is_multicast() {
        let mut group = out_dest;
        group.set_port(DEFAULT_RTCP_PORT);
        match UdpReceiver::join(group, iface.as_deref()) {
            Ok(rx) => {
                let _ = ka9q_radio::multicast::set_multicast_all(rx.socket(), false);
                let _ = rx.socket().set_nonblocking(true);
                Some(rx)
            }
            Err(e) => {
                eprintln!("packetd: RTCP listen {group}: {e}");
                None
            }
        }
    } else {
        None
    };
    let sap_sender = if sap {
        Some(
            UdpSender::new(sap_destination(), ttl, true, iface.as_deref()).unwrap_or_else(|e| {
                eprintln!("packetd: SAP socket: {e}");
                exit(1)
            }),
        )
    } else {
        None
    };
    let sap_start = sap_start_time();
    let sap_id = (unix_time_ns() as u32 ^ out_dest.port() as u32) as u16;
    let sap_source_ip = sender
        .local_addr()
        .map(|a| a.ip())
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let mut last_rtcp = Instant::now();
    let mut last_sap = Instant::now() - Duration::from_secs(5);
    // packetd has no RTP SSRC of its own; use one stable value for the
    // receiver reports it sends as an RTCP receiver.
    let reporter_ssrc = unix_time_ns() as u32 ^ std::process::id();

    // Graceful shutdown on SIGINT/SIGTERM so output SSRCs get an RTCP BYE.
    static STOP: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn on_signal(_sig: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGQUIT, on_signal as *const () as libc::sighandler_t);
    }

    let mut streams: Vec<AudioStream> = Vec::new();
    let mut groups: HashSet<SocketAddr> = HashSet::new();
    for g in &inputs {
        let dest = parse_dest(g, 5004).unwrap_or_else(|e| {
            eprintln!("packetd: {e}");
            exit(1)
        });
        if !groups.insert(dest) {
            continue;
        }
        let stream = AudioStream::join(dest, iface.as_deref(), rate, 1).unwrap_or_else(|e| {
            eprintln!("packetd: {e}");
            exit(1)
        });
        // Every input is drained with try_recv() in the main loop; a quiet
        // stream must never block the others.
        if let Err(e) = stream.set_nonblocking(true) {
            eprintln!("packetd: non-blocking input {}: {e}", dest);
        }
        streams.push(stream);
    }
    // Groups named on the command line are never auto-unjoined.
    let explicit_groups: HashSet<SocketAddr> = groups.clone();

    // The C tool ignores --status-in once any --pcm-in group is given.
    let status_rx = if !inputs.is_empty() {
        if status_in.is_some() {
            eprintln!("packetd: warning: --status-in ignored when --pcm-in specified");
        }
        None
    } else {
        let group = status_in.as_ref().map(|s| {
            parse_dest(s, ka9q_radio::DEFAULT_STAT_PORT).unwrap_or_else(|e| {
                eprintln!("packetd: {e}");
                exit(1)
            })
        });
        match group {
            Some(group) => match spawn_status_listener(group, iface.clone()) {
                Some(rx) => Some(rx),
                None => {
                    eprintln!("packetd: cannot listen for status beacons on {group}");
                    exit(1);
                }
            },
            None => None,
        }
    };

    if verbose {
        eprintln!(
            "packetd: AX.25 -> {out_dest} (ttl {ttl}, {} input group(s))",
            streams.len()
        );
    }

    let mut sessions: HashMap<u32, Session> = HashMap::new();
    let mut status_state: HashMap<u32, StatusEvent> = HashMap::new();
    let mut status_seen: HashMap<u32, Instant> = HashMap::new();
    let mut input_reports: HashMap<u32, InputReport> = HashMap::new();
    let mut rr_senders: HashMap<SocketAddr, UdpSender> = HashMap::new();
    let mut receiver_feedback: HashMap<(u32, u32), ReceiverFeedback> = HashMap::new();
    let mut rtcp_buf = [0u8; 2048];
    let mut packet = Vec::new();
    let mut last_error: Option<(String, Instant)> = None;
    let mut last_prune = Instant::now();
    while !STOP.load(Ordering::Relaxed) {
        // Join PCM groups discovered from status beacons and react to
        // retunes: a changed rate/destination resets that SSRC's decoder,
        // and a destination no longer announced by any status beacon is
        // left by dropping its receiver (closing the socket unjoins it).
        if let Some(rx) = &status_rx {
            while let Ok(ev) = rx.try_recv() {
                status_seen.insert(ev.ssrc, Instant::now());
                if let Some(old) = status_state.insert(ev.ssrc, ev) {
                    if old != ev {
                        if old.rate != ev.rate || old.dest != ev.dest {
                            end_sessions(
                                &mut sessions,
                                rtcp_sender.as_ref(),
                                &[ev.ssrc],
                                &mut last_error,
                            );
                            input_reports.remove(&ev.ssrc);
                            if verbose {
                                eprintln!(
                                    "packetd: ssrc {:08x} retuned ({} -> {} Hz, {} -> {})",
                                    ev.ssrc, old.rate, ev.rate, old.dest, ev.dest
                                );
                            }
                        }
                        if old.dest != ev.dest
                            && should_unjoin(
                                explicit_groups.contains(&old.dest),
                                status_state.values().any(|s| s.dest == old.dest),
                            )
                        {
                            groups.remove(&old.dest);
                            let before = streams.len();
                            streams.retain(|s| s.socket().group != Some(old.dest));
                            if verbose && streams.len() != before {
                                eprintln!("packetd: leaving pcm input {}", old.dest);
                            }
                        }
                    }
                }
                if !groups.contains(&ev.dest)
                    && join_status_input(
                        &mut groups,
                        &mut streams,
                        ev.dest,
                        iface.as_deref(),
                        rate,
                        &mut last_error,
                    ) == JoinOutcome::Joined
                    && verbose
                {
                    eprintln!("packetd: joining pcm input {}", ev.dest);
                }
            }
        }
        // Consume RTCP receiver feedback for the AX.25 output.  The socket is
        // non-blocking, so drain everything queued this iteration.
        if let Some(rx) = &rtcp_listener {
            loop {
                match rx.recv(&mut rtcp_buf) {
                    Ok((n, _)) => match parse_rtcp_compound(&rtcp_buf[..n]) {
                        Ok(packets) => {
                            note_receiver_feedback(&packets, &mut receiver_feedback, verbose)
                        }
                        Err(e) => note_error(&mut last_error, format!("RTCP receive parse: {e}")),
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => {
                        note_error(&mut last_error, format!("RTCP receive: {e}"));
                        break;
                    }
                }
            }
        }
        // Periodic RTCP sender reports and SAP/SDP announcements.
        if let Some(out) = &sap_sender {
            if last_sap.elapsed() >= Duration::from_secs(5) {
                last_sap = Instant::now();
                let info = format!("AX.25 frames from ka9q-radio on {name}");
                let pkt = sap_packet(&SapSession {
                    id: sap_id,
                    source_ip: sap_source_ip,
                    user: std::env::var("USER")
                        .unwrap_or_else(|_| "-".into())
                        .as_str(),
                    hostname: &hostname,
                    start_time: sap_start,
                    session_name: &name,
                    info: &info,
                    dest: out_dest,
                    ttl,
                    media: SapMedia {
                        kind: SapMediaKind::Application,
                        port: out_dest.port(),
                        payload_type: AX25_PT,
                        encoding: "ax.25",
                        rate: 8000,
                        channels: 1,
                    },
                });
                if let Err(e) = out.send(&pkt) {
                    note_error(&mut last_error, format!("SAP send: {e}"));
                }
            }
        }
        if let Some(out) = &rtcp_sender {
            if last_rtcp.elapsed() >= Duration::from_secs(1) {
                last_rtcp = Instant::now();
                for (ssrc, sess) in &sessions {
                    let elapsed = gps_time_ns().saturating_sub(sess.start_gps_ns) / 1_000_000_000;
                    let pkt = rtcp_compound(&RtcpReport {
                        ssrc: *ssrc,
                        rtp_timestamp: elapsed as u32,
                        packet_count: sess.sender.seq as u32,
                        byte_count: sess.payload_bytes as u32,
                        cname_host: &hostname,
                        session_name: &name,
                    });
                    if let Err(e) = out.send(&pkt) {
                        note_error(&mut last_error, format!("RTCP send: {e}"));
                    }
                }
                // Receiver reports for the PCM streams we consume go to each
                // input group's RTCP port, not to the AX.25 output group.
                for report in input_reports.values_mut() {
                    if report.stats.received() == 0 {
                        continue;
                    }
                    let dest = report.rtcp_dest;
                    if !rr_senders.contains_key(&dest) {
                        match UdpSender::new(dest, ttl, true, iface.as_deref()) {
                            Ok(sender) => {
                                rr_senders.insert(dest, sender);
                            }
                            Err(e) => {
                                note_error(
                                    &mut last_error,
                                    format!("RTCP receiver socket {dest}: {e}"),
                                );
                                continue;
                            }
                        }
                    }
                    let rr = report.stats.report();
                    let pkt = rtcp_receiver_report(reporter_ssrc, &[rr], &hostname, &name);
                    if let Some(sender) = rr_senders.get(&dest) {
                        if let Err(e) = sender.send(&pkt) {
                            note_error(&mut last_error, format!("RTCP RR send: {e}"));
                        }
                    }
                }
            }
        }
        if streams.is_empty() {
            thread::sleep(Duration::from_millis(20));
            continue;
        }

        let mut drained = false;
        for stream in &mut streams {
            // Non-blocking drain: every input gets a turn on each pass even
            // when the others are quiet.  The budget keeps one flooding
            // stream from starving the rest.
            for _ in 0..DRAIN_BUDGET {
                let pkt = match stream.try_recv() {
                    Ok(Some(pkt)) => pkt,
                    Ok(None) => break,
                    Err(e) => {
                        note_error(&mut last_error, e.to_string());
                        break;
                    }
                };
                drained = true;
                // Track RFC 3550 receiver statistics for the RTCP RRs.
                if rtcp_sender.is_some() {
                    let rtcp_dest = match stream.socket().group {
                        Some(group) => SocketAddr::new(group.ip(), DEFAULT_RTCP_PORT),
                        None => SocketAddr::new(pkt.source.ip(), DEFAULT_RTCP_PORT),
                    };
                    let rate = pkt.rate.max(1);
                    let entry = input_reports
                        .entry(pkt.ssrc)
                        .or_insert_with(|| InputReport {
                            rtcp_dest,
                            stats: RtcpReceiverStats::new(pkt.ssrc, rate),
                        });
                    entry.rtcp_dest = rtcp_dest;
                    // A marker or rate change starts a fresh accounting
                    // window, so a stream restart is not reported as loss.
                    if entry.stats.clock_rate() != rate || pkt.marker {
                        entry.stats = RtcpReceiverStats::new(pkt.ssrc, rate);
                    }
                    entry
                        .stats
                        .observe(pkt.sequence, pkt.timestamp, Instant::now());
                }
                let channels = pkt.channels.max(1) as usize;
                let spp = (pkt.samples.len() / channels) as u32;
                let mono = if channels == 2 {
                    stereo_to_mono(&pkt.samples)
                } else {
                    pkt.samples.clone()
                };
                let sess = sessions
                    .entry(pkt.ssrc)
                    .or_insert_with(|| Session::new(pkt.ssrc, pkt.rate, channels as u8));
                sess.last_seen = Instant::now();
                // A status beacon can change the stream rate (or the
                // channel count); restart the demodulator cleanly.
                if sess.rate != pkt.rate.max(1000) || sess.channels != channels as u8 {
                    if verbose {
                        eprintln!(
                            "packetd: ssrc {:08x} rate {} -> {} Hz, {} -> {} ch",
                            pkt.ssrc, sess.rate, pkt.rate, sess.channels, channels
                        );
                    }
                    sess.bank = AfskBank::new(pkt.rate.max(1000));
                    sess.rate = pkt.rate.max(1000);
                    sess.channels = channels as u8;
                    sess.primed = false;
                    sess.pending.clear();
                    sess.silent = false;
                }
                let pad = match gap_frames(
                    sess.primed,
                    sess.last_ts,
                    sess.last_spp,
                    pkt.timestamp,
                    spp,
                    pkt.marker,
                ) {
                    Some(pad) => pad,
                    // Probable duplicate or reordered packet.
                    None => continue,
                };
                let mut frames = Vec::new();
                if pad > 0 {
                    let silence = gap_silence(pad, 1, MAX_GAP_FRAMES);
                    frames.extend(sess.feed_gap(&silence));
                }
                frames.extend(sess.feed(&mono));
                sess.last_ts = pkt.timestamp;
                sess.last_spp = spp;
                sess.primed = true;

                for frame in frames {
                    let ax = Ax25Frame::parse(&frame);
                    // C advances the output timestamp by the frame length
                    // in bytes (FCS included), not by audio samples.
                    sess.sender
                        .packet(&frame, frame.len() as u32, false, &mut packet);
                    sess.payload_bytes = sess.payload_bytes.saturating_add(frame.len() as u64);
                    if let Err(e) = sender.send(&packet) {
                        note_error(&mut last_error, format!("send: {e}"));
                    }
                    if verbose {
                        match ax {
                            Some(ax) => println!("{:08x} {}", pkt.ssrc, ax.tnc2()),
                            None => {
                                println!("{:08x} {} bytes (unparsed)", pkt.ssrc, frame.len())
                            }
                        }
                    }
                }
            }
        }
        if !drained {
            // No input had anything queued; yield instead of spinning.
            thread::sleep(Duration::from_millis(1));
        }

        if last_prune.elapsed() >= Duration::from_secs(60) {
            let now = Instant::now();
            receiver_feedback.retain(|_, f| f.at.elapsed() < SESSION_IDLE);
            if verbose && !receiver_feedback.is_empty() {
                eprintln!(
                    "packetd: {} RTCP receiver(s) reporting on {} output SSRC(s)",
                    receiver_feedback.len(),
                    receiver_feedback
                        .keys()
                        .map(|(ssrc, _)| *ssrc)
                        .collect::<HashSet<_>>()
                        .len()
                );
                for f in receiver_feedback.values() {
                    eprintln!(
                        "packetd:   {:08x} <- {:08x}: loss {}/256 ({}), jitter {}",
                        f.report.ssrc,
                        f.remote_ssrc,
                        f.report.lost_fraction,
                        f.report.lost_packets,
                        f.report.jitter
                    );
                }
            }
            let expired: Vec<u32> = sessions
                .iter()
                .filter(|(_, s)| s.last_seen.elapsed() >= SESSION_IDLE)
                .map(|(ssrc, _)| *ssrc)
                .collect();
            end_sessions(
                &mut sessions,
                rtcp_sender.as_ref(),
                &expired,
                &mut last_error,
            );
            // Forget channels whose status beacons stopped, and leave PCM
            // groups that were auto-joined for them but are no longer
            // announced by any live channel.
            let stale_channels: Vec<u32> = status_seen
                .iter()
                .filter(|(_, t)| now.duration_since(**t) >= SESSION_IDLE)
                .map(|(ssrc, _)| *ssrc)
                .collect();
            end_sessions(
                &mut sessions,
                rtcp_sender.as_ref(),
                &stale_channels,
                &mut last_error,
            );
            for ssrc in stale_channels {
                status_seen.remove(&ssrc);
                status_state.remove(&ssrc);
                input_reports.remove(&ssrc);
            }
            let active: HashSet<SocketAddr> = status_state.values().map(|s| s.dest).collect();
            let stale_groups: Vec<SocketAddr> = groups
                .iter()
                .filter(|g| !explicit_groups.contains(*g) && !active.contains(*g))
                .cloned()
                .collect();
            for group in stale_groups {
                groups.remove(&group);
                streams.retain(|s| s.socket().group != Some(group));
                let rtcp_group = SocketAddr::new(group.ip(), DEFAULT_RTCP_PORT);
                rr_senders.remove(&rtcp_group);
                input_reports.retain(|_, r| r.rtcp_dest.ip() != group.ip());
                if verbose {
                    eprintln!("packetd: expiring pcm input {group}");
                }
            }
            last_prune = Instant::now();
        }
    }

    // Leaving: tell RTCP listeners that every remaining output SSRC is gone.
    let remaining: Vec<u32> = sessions.keys().copied().collect();
    end_sessions(
        &mut sessions,
        rtcp_sender.as_ref(),
        &remaining,
        &mut last_error,
    );
}

#[cfg(test)]
mod tests {
    use super::{
        avahi_dns_name, block_samples, end_sessions, ends_in_silence, gap_frames,
        join_status_input, note_receiver_feedback, receiver_reports, should_unjoin, JoinOutcome,
        Session,
    };
    use ka9q_radio::afsk::modulate;
    use ka9q_radio::ax25::{Address, Ax25Frame};
    use ka9q_radio::multicast::UdpSender;
    use ka9q_radio::netaudio::{gap_silence, MAX_GAP_FRAMES};
    use ka9q_radio::report::{parse_rtcp_compound, rtcp_receiver_report, RtcpPacket};
    use ka9q_radio::rtp::{gen_sr, RtcpReceiverReport, RtcpSenderReport, RTCP_BYE};
    use std::collections::{HashMap, HashSet};
    use std::net::SocketAddr;
    use std::time::Duration;

    #[test]
    fn explicit_groups_are_never_auto_unjoined() {
        assert!(!should_unjoin(true, false));
        assert!(should_unjoin(false, false));
    }

    #[test]
    fn groups_still_announced_stay_joined() {
        assert!(!should_unjoin(false, true));
        assert!(!should_unjoin(true, true));
    }

    #[test]
    fn contiguous_packets_need_no_padding() {
        assert_eq!(gap_frames(true, 1000, 480, 1480, 480, false), Some(0));
    }

    #[test]
    fn lost_packet_is_padded() {
        assert_eq!(gap_frames(true, 1000, 480, 1960, 480, false), Some(480));
    }

    #[test]
    fn duplicate_or_reordered_is_dropped() {
        assert_eq!(gap_frames(true, 1000, 480, 1000, 480, false), None);
        assert_eq!(gap_frames(true, 1000, 480, 900, 480, false), None);
    }

    #[test]
    fn marker_resets_accounting() {
        // A new stream may start at any timestamp; never invent a gap.
        assert_eq!(gap_frames(true, 1000, 480, 99_000, 480, true), Some(0));
        assert_eq!(gap_frames(false, 0, 0, 99_000, 480, false), Some(0));
    }

    #[test]
    fn timestamp_wraparound_is_contiguous() {
        assert_eq!(
            gap_frames(true, u32::MAX - 100, 480, 379, 480, false),
            Some(0)
        );
    }

    #[test]
    fn unknown_sample_count_never_pads() {
        assert_eq!(gap_frames(true, 1000, 480, 5000, 0, false), Some(0));
    }

    #[test]
    fn inbound_receiver_report_is_tracked_per_reporter() {
        let rr = RtcpReceiverReport {
            ssrc: 0x0a0b_0c0d,
            lost_fraction: 0x40,
            lost_packets: 1,
            highest_seq: 99,
            jitter: 12,
            lsr: 0,
            dlsr: 0,
        };
        let pkt = rtcp_receiver_report(0x1111_2222, &[rr], "host", "packetd");
        let parsed = parse_rtcp_compound(&pkt).expect("RR+SDES parses");
        let mut feedback = HashMap::new();
        note_receiver_feedback(&parsed, &mut feedback, false);
        let got = feedback
            .get(&(rr.ssrc, 0x1111_2222))
            .expect("receiver feedback");
        assert_eq!(got.remote_ssrc, 0x1111_2222);
        assert_eq!(got.report.ssrc, rr.ssrc);
        assert_eq!(got.report.lost_fraction, rr.lost_fraction);
        assert_eq!(got.report.lost_packets, rr.lost_packets);
        assert_eq!(got.report.highest_seq, rr.highest_seq);
        assert_eq!(got.report.jitter, rr.jitter);
        assert_eq!(got.report.lsr, rr.lsr);
        assert_eq!(got.report.dlsr, rr.dlsr);
    }

    #[test]
    fn sender_report_receiver_blocks_are_tracked_too() {
        let rr = RtcpReceiverReport {
            ssrc: 0x0a0b_0c0d,
            lost_fraction: 7,
            lost_packets: 2,
            highest_seq: 10,
            jitter: 3,
            lsr: 4,
            dlsr: 5,
        };
        let sr = RtcpSenderReport {
            ssrc: 0x3333_4444,
            ..Default::default()
        };
        let pkt = gen_sr(&sr, &[rr]);
        let parsed = parse_rtcp_compound(&pkt).expect("SR parses");
        let mut feedback = HashMap::new();
        note_receiver_feedback(&parsed, &mut feedback, false);
        let got = feedback
            .get(&(rr.ssrc, sr.ssrc))
            .expect("SR receiver block");
        assert_eq!(got.remote_ssrc, sr.ssrc);
        assert_eq!(got.report.lost_fraction, rr.lost_fraction);
        assert_eq!(got.report.lost_packets, rr.lost_packets);
    }

    #[test]
    fn non_report_segments_are_ignored() {
        let parsed =
            parse_rtcp_compound(&ka9q_radio::report::rtcp_bye(&[1, 2])).expect("BYE parses");
        assert_eq!(parsed.len(), 1);
        match &parsed[0] {
            RtcpPacket::Bye { ssrcs, reason } => {
                assert_eq!(ssrcs, &[1, 2]);
                assert!(reason.is_none());
            }
            other => panic!("expected BYE, got {other:?}"),
        }
        assert!(receiver_reports(&parsed[0]).is_empty());
        let mut feedback = HashMap::new();
        note_receiver_feedback(&parsed, &mut feedback, false);
        assert!(feedback.is_empty());
    }

    #[test]
    fn ending_sessions_sends_one_bye_for_live_ssrcs() {
        let rx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let tx = UdpSender::new(rx.local_addr().unwrap(), 1, true, None).unwrap();
        let mut sessions = HashMap::new();
        sessions.insert(0x1234, Session::new(0x1234, 24_000, 1));
        let mut last_error = None;
        // 0x5678 has no session: it must not appear in the BYE.
        end_sessions(&mut sessions, Some(&tx), &[0x1234, 0x5678], &mut last_error);
        assert!(sessions.is_empty());
        let mut buf = [0u8; 64];
        let (n, _) = rx.recv_from(&mut buf).expect("BYE datagram");
        assert_eq!(buf[1], RTCP_BYE);
        assert_eq!(buf[0], 0x81); // one SSRC
        assert_eq!(&buf[4..8], &0x1234u32.to_be_bytes());
        assert_eq!(n, 8);
        assert!(last_error.is_none());
    }

    #[test]
    fn failed_pcm_join_is_retried_on_the_next_status_beacon() {
        let dest: SocketAddr = "239.55.66.77:54321".parse().unwrap();
        let mut groups = HashSet::new();
        let mut streams = Vec::new();
        let mut last_error = None;
        // An interface that cannot exist makes the join fail deterministically.
        assert_eq!(
            join_status_input(
                &mut groups,
                &mut streams,
                dest,
                Some("nosuchif0"),
                24_000,
                &mut last_error
            ),
            JoinOutcome::Failed
        );
        assert!(!groups.contains(&dest), "failed group must be forgotten");
        assert!(streams.is_empty());
        assert!(last_error.is_some());
        // The next beacon retries instead of being skipped as already joined.
        assert_eq!(
            join_status_input(
                &mut groups,
                &mut streams,
                dest,
                Some("nosuchif0"),
                24_000,
                &mut last_error
            ),
            JoinOutcome::Failed
        );

        // A successful join is remembered and not repeated.
        let ok: SocketAddr = "127.0.0.1:0".parse().unwrap();
        assert_eq!(
            join_status_input(&mut groups, &mut streams, ok, None, 24_000, &mut last_error),
            JoinOutcome::Joined
        );
        assert!(groups.contains(&ok));
        assert_eq!(streams.len(), 1);
        assert_eq!(
            join_status_input(&mut groups, &mut streams, ok, None, 24_000, &mut last_error),
            JoinOutcome::AlreadyJoined
        );
    }

    #[test]
    fn avahi_name_strips_port_and_interface() {
        assert_eq!(avahi_dns_name("ax25.local", "host"), "ax25.local");
        assert_eq!(avahi_dns_name("ax25.local:5004,eth0", "host"), "ax25.local");
        assert_eq!(avahi_dns_name("", "host"), "host");
    }

    #[test]
    fn processing_block_is_twenty_milliseconds() {
        assert_eq!(block_samples(48_000), 960);
        assert_eq!(block_samples(24_000), 480);
        assert_eq!(block_samples(8_000), 160);
        assert_eq!(block_samples(0), 1);
    }

    #[test]
    fn squelch_close_is_detected_from_the_block_tail() {
        let mut block = vec![0.5f32; 960];
        assert!(!ends_in_silence(&block));
        for s in &mut block[860..] {
            *s = 0.0;
        }
        assert!(ends_in_silence(&block));
        // A run of zeroes that does not reach the tail is not a close.
        let mut block = vec![0.0f32; 960];
        block[959] = 0.25;
        assert!(!ends_in_silence(&block));
        assert!(ends_in_silence(&[0.0, 0.0]));
    }

    fn tail_frame(info: &[u8]) -> Ax25Frame {
        Ax25Frame {
            destination: Address::new("APRS", 0),
            source: Address::new("N0CALL", 1),
            digipeaters: vec![],
            control: 0x03,
            pid: Some(0xf0),
            info: info.to_vec(),
        }
    }

    #[test]
    fn squelch_close_pad_flushes_the_tail_frame() {
        let rate = 24_000;
        let data = tail_frame(b">tail").encode();
        let audio = modulate(&data, rate);
        // Drop the final flag so the remaining closing flag ends exactly at
        // the input boundary: its filtered tail is still inside the analytic
        // bandpass when the squelch closes.
        let samples_per_bit = (rate as f64 / 1200.0).round() as usize;
        let cut = audio.len().saturating_sub(8 * samples_per_bit);
        assert!(cut > 0);

        let mut sess = Session::new(0x1234_5678, rate, 1);
        let mut frames = sess.feed(&audio[..cut]);
        assert!(
            frames.is_empty(),
            "frame should not complete before the filter is flushed"
        );
        // A zero block completes the pending partial block; the five-block
        // pad then flushes the filter and releases the frame.
        frames.extend(sess.feed_gap(&vec![0.0f32; block_samples(rate)]));
        assert!(
            frames.iter().any(|frame| frame == &data),
            "tail frame was not flushed (got {} frame(s))",
            frames.len()
        );
    }

    #[test]
    fn rtp_gap_flushes_and_keeps_gap_accounting() {
        let rate = 24_000;
        let data = tail_frame(b">gap").encode();
        let audio = modulate(&data, rate);
        let samples_per_bit = (rate as f64 / 1200.0).round() as usize;
        let cut = audio.len().saturating_sub(8 * samples_per_bit);

        let mut sess = Session::new(0x0abc, rate, 1);
        sess.primed = true;
        sess.last_ts = 1_000;
        sess.last_spp = 480;
        let pad = gap_frames(sess.primed, sess.last_ts, sess.last_spp, 1_480, 480, false);
        assert_eq!(pad, Some(0));

        let mut frames = sess.feed(&audio[..cut]);
        frames.extend(sess.feed_gap(&gap_silence(480, 1, MAX_GAP_FRAMES)));
        assert!(
            frames.iter().any(|frame| frame == &data),
            "gap pad did not flush the tail frame"
        );
    }
}
