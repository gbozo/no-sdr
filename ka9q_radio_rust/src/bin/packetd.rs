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
//! TOS), and `--rtcp`/`--sap` add RTCP sender reports and SAP/SDP
//! announcements for the AX.25 output.  When status beacons retune a channel,
//! that channel's decoder session is reset and abandoned auto-joined PCM
//! groups are left (their sockets are closed).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::process::exit;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ka9q_radio::afsk::AfskBank;
use ka9q_radio::audio::stereo_to_mono;
use ka9q_radio::ax25::Ax25Frame;
use ka9q_radio::multicast::{parse_dest, set_default_tos, UdpReceiver, UdpSender};
use ka9q_radio::netaudio::{gap_silence, AudioStream};
use ka9q_radio::report::{
    local_hostname, rtcp_compound, sap_destination, sap_packet, sap_start_time, RtcpReport,
    SapMedia, SapMediaKind, SapSession,
};
use ka9q_radio::rtp::{RtpSender, AX25_PT};
use ka9q_radio::status::{decode_status, ChannelStatus, FrontendStatus, PacketType};
use ka9q_radio::util::{gps_time_ns, unix_time_ns};
use ka9q_radio::DEFAULT_RTCP_PORT;

/// C packetd pads at most this many samples across a gap.
const MAX_GAP_PAD: u32 = 1920;
/// C `Mcast_ttl = 10` (very low intensity output).
const DEFAULT_TTL: u8 = 10;
/// Drop per-SSRC state that has been silent this long.
const SESSION_IDLE: Duration = Duration::from_secs(600);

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
           --rtcp                send RTCP sender reports for output SSRCs\n\
           --sap                 announce the AX.25 output with SAP/SDP\n\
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
        }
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
    let mut packet = Vec::new();
    let mut last_error: Option<(String, Instant)> = None;
    let mut last_prune = Instant::now();
    loop {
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
                            sessions.remove(&ev.ssrc);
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
                if !groups.insert(ev.dest) {
                    continue;
                }
                match AudioStream::join(ev.dest, iface.as_deref(), rate, 1) {
                    Ok(stream) => {
                        if verbose {
                            eprintln!("packetd: joining pcm input {}", ev.dest);
                        }
                        streams.push(stream);
                    }
                    Err(e) => note_error(&mut last_error, format!("joining {}: {e}", ev.dest)),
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
            }
        }
        if streams.is_empty() {
            thread::sleep(Duration::from_millis(20));
            continue;
        }

        for stream in &mut streams {
            match stream.recv_timeout(Duration::from_millis(5)) {
                Ok(Some(pkt)) => {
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
                        let silence = gap_silence(pad, 1, MAX_GAP_PAD);
                        frames.extend(sess.bank.push_samples_full(&silence));
                    }
                    frames.extend(sess.bank.push_samples_full(&mono));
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
                Ok(None) => {}
                Err(e) => note_error(&mut last_error, e.to_string()),
            }
        }

        if last_prune.elapsed() >= Duration::from_secs(60) {
            let now = Instant::now();
            sessions.retain(|_, s| s.last_seen.elapsed() < SESSION_IDLE);
            // Forget channels whose status beacons stopped, and leave PCM
            // groups that were auto-joined for them but are no longer
            // announced by any live channel.
            let stale_channels: Vec<u32> = status_seen
                .iter()
                .filter(|(_, t)| now.duration_since(**t) >= SESSION_IDLE)
                .map(|(ssrc, _)| *ssrc)
                .collect();
            for ssrc in stale_channels {
                status_seen.remove(&ssrc);
                status_state.remove(&ssrc);
                sessions.remove(&ssrc);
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
                if verbose {
                    eprintln!("packetd: expiring pcm input {group}");
                }
            }
            last_prune = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{gap_frames, should_unjoin};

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
}
