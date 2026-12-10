//! `opusd` — transcode a PCM RTP stream (or several) to Opus RTP.
//!
//! Mirrors `opusd.c`: one session/encoder/RTP sender per (sender, input SSRC),
//! preserving the input SSRC and channel count on the output.  A rate or
//! channel-count change recreates the encoder; an idle session is dropped
//! after 10 seconds, as C does.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::process::exit;
use std::time::{Duration, Instant};

use ka9q_radio::audio::{LinearResampler, OpusEncoder};
use ka9q_radio::multicast::UdpSender;
use ka9q_radio::netaudio::{AudioPacket, AudioStream};
use ka9q_radio::rtp::{RtpSender, OPUS_PT};

const OPUS_RATE: u32 = 48_000;
/// Default Opus block time, matching C `Opus_blocktime = 20`.
const BLOCK_MS: f64 = 20.0;
/// Session idle timeout, matching the 10 s `pthread_cond_timedwait` in C.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// Legal Opus frame durations (ms), used to pick the largest frame that fits
/// the accumulated PCM exactly as C's `send_samples()` does.
const FRAME_MS: [f64; 9] = [120.0, 100.0, 80.0, 60.0, 40.0, 20.0, 10.0, 5.0, 2.5];

/// Convert a command-line Opus bitrate the way C does and clamp it to the
/// range libopus accepts.  `kbps_threshold` is 500 for `opusd.c` (which
/// assumes anything below 500 was given in kb/s) and 6000 for `opussend.c`.
fn normalize_bitrate(requested: i32, kbps_threshold: i32) -> i32 {
    let mut bitrate = requested;
    if bitrate < kbps_threshold {
        bitrate *= 1000;
    }
    bitrate.clamp(500, 510_000)
}

fn opus_channels(channels: u8) -> u8 {
    if channels >= 2 {
        2
    } else {
        1
    }
}

/// One transcoding session, keyed by input sender + SSRC like C's
/// `lookup_session()`.
struct Session {
    ssrc: u32,
    rate: u32,
    channels: u8,
    bitrate: i32,
    resampler: LinearResampler,
    encoder: OpusEncoder,
    rtp: RtpSender,
    /// Resampled 48 kHz interleaved PCM waiting for a whole Opus frame.
    buffer: Vec<f32>,
    /// Set after a discontinuity so the next transmitted frame carries the
    /// RTP marker bit (C's `sp->silence`).
    pending_marker: bool,
    last_seen: Instant,
}

/// One encoded Opus frame plus the 48 kHz sample count it represents.
struct Encoded {
    payload: Vec<u8>,
    frames: u32,
    marker: bool,
}

impl Session {
    fn new(ssrc: u32, rate: u32, channels: u8, bitrate: i32) -> Result<Self, String> {
        let channels = opus_channels(channels);
        let encoder = OpusEncoder::new(
            OPUS_RATE,
            channels,
            opus::Application::Audio,
            bitrate,
            opus::Bandwidth::Fullband,
            opus::Signal::Auto,
            false,
            false,
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            ssrc,
            rate,
            channels,
            bitrate,
            resampler: LinearResampler::new(rate, OPUS_RATE, channels as usize, channels as usize),
            encoder,
            rtp: RtpSender::new(ssrc, OPUS_PT),
            buffer: Vec::new(),
            pending_marker: false,
            last_seen: Instant::now(),
        })
    }

    /// Rebuild the resampler and encoder after the input rate or channel
    /// count changes, keeping the RTP sender (SSRC, sequence, timestamp).
    fn rebuild(&mut self, rate: u32, channels: u8) -> Result<(), String> {
        let bitrate = self.bitrate;
        let channels = opus_channels(channels);
        self.encoder = OpusEncoder::new(
            OPUS_RATE,
            channels,
            opus::Application::Audio,
            bitrate,
            opus::Bandwidth::Fullband,
            opus::Signal::Auto,
            false,
            false,
        )
        .map_err(|e| e.to_string())?;
        self.rate = rate;
        self.channels = channels;
        self.resampler =
            LinearResampler::new(rate, OPUS_RATE, channels as usize, channels as usize);
        self.buffer.clear();
        Ok(())
    }

    /// Feed one decoded input packet, returning the Opus frames that are now
    /// complete.
    fn push(&mut self, pkt: &AudioPacket, out: &mut Vec<Encoded>) {
        self.last_seen = Instant::now();
        let channels = opus_channels(pkt.channels);
        if pkt.rate != self.rate || channels != self.channels {
            // C re-creates the encoder (and therefore its state) when the
            // payload type changes rate or channel count.
            let rate = pkt.rate;
            if let Err(e) = self.rebuild(rate, channels) {
                eprintln!("opusd: ssrc {:08x}: {e}", self.ssrc);
                return;
            }
        }
        if pkt.marker || (pkt.rate > 0 && pkt.gap_samples > 4 * pkt.rate) {
            // Marker bit or >4 s discontinuity: reset the encoder and mark
            // the next transmitted frame as the start of a talk spurt.
            let _ = self.encoder.reset();
            self.pending_marker = true;
            self.buffer.clear();
        }
        let resampled = self.resampler.process(&pkt.samples);
        self.buffer.extend_from_slice(&resampled);
        self.send_available(out);
    }

    fn send_available(&mut self, out: &mut Vec<Encoded>) {
        let channels = self.channels as usize;
        loop {
            let buffered_ms =
                1000.0 * (self.buffer.len() / channels.max(1)) as f64 / OPUS_RATE as f64;
            if buffered_ms < BLOCK_MS {
                break;
            }
            let Some(ms) = FRAME_MS.iter().copied().find(|&ms| buffered_ms >= ms) else {
                break;
            };
            let frames = (ms * OPUS_RATE as f64 / 1000.0).round() as usize;
            let samples = frames * channels;
            if samples == 0 || self.buffer.len() < samples {
                break;
            }
            let mut payload = Vec::new();
            if self
                .encoder
                .encode(&self.buffer[..samples], &mut payload)
                .is_err()
            {
                // Drop the incomplete frame so a bad encoder cannot wedge the
                // session; C asserts here, but a daemon should keep running.
                self.buffer.drain(..samples);
                continue;
            }
            self.buffer.drain(..samples);
            let marker = std::mem::take(&mut self.pending_marker);
            out.push(Encoded {
                payload,
                frames: frames as u32,
                marker,
            });
        }
        // Never let a stalled encoder accumulate more than ~2 s of audio.
        let cap = 2 * OPUS_RATE as usize * channels;
        if self.buffer.len() > cap {
            let excess = self.buffer.len() - cap;
            let excess = (excess / channels) * channels;
            self.buffer.drain(..excess);
        }
    }
}

fn usage() {
    println!(
        "usage: opusd --pcm-in GROUP --opus-out GROUP [--iface IF] [--rate HZ] \
         [--channels N] [--bitrate BPS] [--ttl N]"
    );
}

fn main() {
    let mut input = None;
    let mut output = None;
    let mut iface = None;
    let mut rate = 24_000u32;
    let mut channels = 1u8;
    // C's opusd default is 32000 b/s (32 kb/s).
    let mut bitrate = 32_000i32;
    let mut ttl = 1u8;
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
            "-I" | "--pcm-in" => input = Some(need()),
            "-R" | "--opus-out" => output = Some(need()),
            "--iface" | "-A" => iface = Some(need()),
            // The input rate/channels are only a join fallback: sessions take
            // their real values from each input payload type.
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--channels" => channels = need().parse().unwrap_or(channels),
            "--bitrate" | "-o" => bitrate = need().parse().unwrap_or(bitrate),
            "--ttl" | "-T" => ttl = need().parse().unwrap_or(ttl),
            _ => {}
        }
    }
    let (Some(input), Some(output)) = (input, output) else {
        eprintln!("opusd: must specify --pcm-in and --opus-out");
        exit(2);
    };
    let bitrate = normalize_bitrate(bitrate, 500);
    let in_dest: SocketAddr = ka9q_radio::multicast::parse_dest(&input, 5004).unwrap_or_else(|e| {
        eprintln!("opusd: {e}");
        exit(1)
    });
    let out_dest: SocketAddr =
        ka9q_radio::multicast::parse_dest(&output, 5004).unwrap_or_else(|e| {
            eprintln!("opusd: {e}");
            exit(1)
        });
    let mut stream =
        AudioStream::join(in_dest, iface.as_deref(), rate, channels).unwrap_or_else(|e| {
            eprintln!("opusd: {e}");
            exit(1)
        });
    let sender = UdpSender::new(out_dest, ttl, true, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("opusd: {e}");
        exit(1)
    });
    let mut sessions: HashMap<(SocketAddr, u32), Session> = HashMap::new();
    let mut packet = Vec::new();
    let mut encoded = Vec::new();
    let mut count = 0u64;
    loop {
        match stream.recv_timeout(Duration::from_secs(2)) {
            Ok(Some(pkt)) => {
                let key = (pkt.source, pkt.ssrc);
                if !sessions.contains_key(&key) {
                    match Session::new(pkt.ssrc, pkt.rate, pkt.channels, bitrate) {
                        Ok(s) => {
                            sessions.insert(key, s);
                        }
                        Err(e) => {
                            eprintln!("opusd: ssrc {:08x}: cannot create encoder: {e}", pkt.ssrc);
                            continue;
                        }
                    }
                }
                let Some(session) = sessions.get_mut(&key) else {
                    continue;
                };
                encoded.clear();
                session.push(&pkt, &mut encoded);
                for frame in &encoded {
                    session
                        .rtp
                        .packet(&frame.payload, frame.frames, frame.marker, &mut packet);
                    if sender.send(&packet).is_err() {
                        eprintln!("opusd: {count} packets");
                        return;
                    }
                    count += 1;
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("opusd: {e}");
                break;
            }
        }
        let now = Instant::now();
        sessions.retain(|_, s| now.duration_since(s.last_seen) < IDLE_TIMEOUT);
    }
    eprintln!("opusd: {count} packets from {} session(s)", sessions.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    use ka9q_radio::rtp::Encoding;
    use std::net::{Ipv4Addr, SocketAddrV4};

    fn packet(ssrc: u32, rate: u32, channels: u8, frames: usize) -> AudioPacket {
        AudioPacket {
            source: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5004)),
            ssrc,
            payload_type: 113,
            sequence: 1,
            timestamp: 0,
            marker: false,
            rate,
            channels,
            encoding: Encoding::S16Be,
            samples: vec![0.1; frames * channels as usize],
            payload_len: frames * channels as usize * 2,
            payload: Vec::new(),
            gap_samples: 0,
        }
    }

    #[test]
    fn bitrate_uses_c_units_and_clamp() {
        // opusd: anything under 500 is assumed to be kb/s.
        assert_eq!(normalize_bitrate(32, 500), 32_000);
        assert_eq!(normalize_bitrate(32000, 500), 32_000);
        assert_eq!(normalize_bitrate(499, 500), 499_000);
        assert_eq!(normalize_bitrate(500, 500), 500);
        // Clamped to libopus' 510 kb/s ceiling.
        assert_eq!(normalize_bitrate(900_000, 500), 510_000);
        assert_eq!(normalize_bitrate(1_000_000, 500), 510_000);
        // Above the threshold it is already bits/s.
        assert_eq!(normalize_bitrate(900, 500), 900);
        // Zero/negative is not a valid bitrate; keep it at the floor.
        assert_eq!(normalize_bitrate(0, 500), 500);
        // opussend's 6000 threshold behaves the same way.
        assert_eq!(normalize_bitrate(32, 6000), 32_000);
        assert_eq!(normalize_bitrate(6000, 6000), 6000);
    }

    #[test]
    fn session_preserves_input_ssrc_and_channels() {
        let s = Session::new(0xdead_beef, 24_000, 1, 32_000).unwrap();
        assert_eq!(s.rtp.ssrc, 0xdead_beef);
        assert_eq!(s.encoder.channels, 1);
        assert_eq!(s.channels, 1);
        // Stereo input keeps two channels.
        let s = Session::new(0x1, 48_000, 2, 32_000).unwrap();
        assert_eq!(s.encoder.channels, 2);
        // More than two input channels is clamped to stereo, as Opus requires.
        let s = Session::new(0x2, 48_000, 4, 32_000).unwrap();
        assert_eq!(s.channels, 2);
    }

    #[test]
    fn session_rebuilds_on_rate_and_channel_change() {
        let mut s = Session::new(0xabc, 24_000, 1, 32_000).unwrap();
        s.rtp.seq = 42;
        s.rtp.timestamp = 1000;
        s.rebuild(48_000, 2).unwrap();
        assert_eq!(s.rate, 48_000);
        assert_eq!(s.channels, 2);
        assert_eq!(s.encoder.channels, 2);
        // The RTP sender survives a rebuild so sequence/SSRC stay coherent.
        assert_eq!(s.rtp.ssrc, 0xabc);
        assert_eq!(s.rtp.seq, 42);
        assert_eq!(s.rtp.timestamp, 1000);
        // Feeding a packet with the new rate/channels needs no further
        // rebuild and produces stereo output.
        let mut out = Vec::new();
        s.push(&packet(0xabc, 48_000, 2, 960), &mut out);
        assert_eq!(s.rate, 48_000);
        assert_eq!(s.channels, 2);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].frames, 960);
    }

    #[test]
    fn twenty_ms_of_input_produces_one_opus_frame() {
        let mut s = Session::new(0xabc, 48_000, 1, 32_000).unwrap();
        let mut out = Vec::new();
        s.push(&packet(0xabc, 48_000, 1, 960), &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].frames, 960);
        assert!(!out[0].payload.is_empty());
        // A partial 5 ms packet is buffered, not dropped.
        let mut out2 = Vec::new();
        s.push(&packet(0xabc, 48_000, 1, 240), &mut out2);
        assert!(out2.is_empty());
        s.push(&packet(0xabc, 48_000, 1, 720), &mut out2);
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0].frames, 960);
    }

    #[test]
    fn marker_resets_and_marks_the_next_frame() {
        let mut s = Session::new(0xabc, 48_000, 1, 32_000).unwrap();
        let mut p = packet(0xabc, 48_000, 1, 960);
        p.marker = true;
        let mut out = Vec::new();
        s.push(&p, &mut out);
        assert_eq!(out.len(), 1);
        assert!(out[0].marker);
        // Only the first frame after the discontinuity is marked.
        let mut out = Vec::new();
        s.push(&packet(0xabc, 48_000, 1, 960), &mut out);
        assert_eq!(out.len(), 1);
        assert!(!out[0].marker);
    }
}
