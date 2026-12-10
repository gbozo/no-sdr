//! `monitor` — receive and record an audio RTP stream.
//!
//! The C version plays audio through PortAudio.  This port records to a WAV
//! file, writes decoded PCM to stdout, or pipes decoded PCM into a player
//! process (`--exec 'aplay -f S16_LE -r 48000 -c 2'`), which keeps the build
//! free of audio-backend dependencies.
//!
//! `--stdout` and `--exec` emit **decoded 16-bit little-endian PCM** at the
//! configured `--rate`/`--channels` (default 48000 Hz stereo), the same
//! format C `monitor`'s `-P pipe` output uses.  Every active session is
//! resampled to that format and summed, like C's PortAudio/pipe mixer; an
//! SSRC selected with `--ssrc` alone is mixed.  The WAV path instead records
//! one latched session at its native rate/channel count (and starts a new
//! numbered file if the sender restarts with different parameters).

use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{exit, Command, Stdio};
use std::time::{Duration, Instant};

use ka9q_radio::audio::{LinearResampler, WavWriter};
use ka9q_radio::config::Dictionary;
use ka9q_radio::control::parse_ssrc;
use ka9q_radio::netaudio::{gap_silence, AudioPacket, AudioStream, MAX_GAP_FRAMES};
use ka9q_radio::util::f32_to_i16_sat;

enum Sink {
    /// A WAV file opened on the first audio packet, once the stream's real
    /// sample rate and channel count are known.  A sender restart with a
    /// different rate/channel count closes the current file and opens a
    /// numbered continuation instead of overwriting the earlier recording.
    Wav {
        base: PathBuf,
        path: PathBuf,
        writer: Option<WavWriter>,
        rate: u32,
        channels: u8,
        index: u32,
    },
    RawStdout,
    Pipe(std::process::Child),
}

impl Sink {
    fn write(&mut self, samples: &[f32], rate: u32, channels: u8) -> io::Result<()> {
        match self {
            Sink::Wav {
                base,
                path,
                writer,
                rate: cur_rate,
                channels: cur_channels,
                index,
            } => {
                let rate = rate.max(1);
                let channels = channels.max(1);
                if writer.is_some() && (*cur_rate != rate || *cur_channels != channels) {
                    if let Some(w) = writer.take() {
                        let _ = w.finish();
                    }
                    *index += 1;
                    *path = continuation_path(base, *index);
                    eprintln!(
                        "monitor: stream changed to {} Hz {} ch; recording to {}",
                        rate,
                        channels,
                        path.display()
                    );
                }
                if writer.is_none() {
                    *writer = Some(WavWriter::create(&*path, channels as u16, rate)?);
                    *cur_rate = rate;
                    *cur_channels = channels;
                    eprintln!(
                        "monitor: recording to {} ({} Hz, {} ch)",
                        path.display(),
                        rate,
                        channels
                    );
                }
                writer.as_mut().unwrap().write_f32(samples)
            }
            Sink::RawStdout => {
                let pcm = pcm16le(samples);
                let mut out = io::stdout().lock();
                out.write_all(&pcm)?;
                out.flush()
            }
            Sink::Pipe(child) => {
                if let Some(stdin) = &mut child.stdin {
                    let pcm = pcm16le(samples);
                    stdin.write_all(&pcm)?;
                    stdin.flush()
                } else {
                    Ok(())
                }
            }
        }
    }

    fn finish(self) -> io::Result<()> {
        match self {
            Sink::Wav { writer, .. } => match writer {
                Some(w) => w.finish(),
                None => Ok(()),
            },
            Sink::RawStdout => io::stdout().flush(),
            Sink::Pipe(mut c) => {
                drop(c.stdin.take());
                let _ = c.wait();
                Ok(())
            }
        }
    }
}

/// Per-session state for the raw (stdout/exec) mixer.
struct MixSession {
    in_rate: u32,
    in_ch: u8,
    resampler: LinearResampler,
    /// Interleaved samples already converted to the output rate/channels.
    pending: VecDeque<f32>,
    last_seen: Instant,
}

/// Resamples every accepted session to the configured raw output format and
/// sums them, mirroring C `monitor`'s PortAudio/pipe mixer.  The sink expects
/// interleaved S16LE at `rate`/`channels`.
struct RawMixer {
    rate: u32,
    channels: usize,
    sessions: HashMap<u32, MixSession>,
}

impl RawMixer {
    fn new(rate: u32, channels: u8) -> Self {
        Self {
            rate: rate.max(1),
            channels: channels.max(1) as usize,
            sessions: HashMap::new(),
        }
    }

    /// Convert one packet to the output format, add any lost-frame silence
    /// and return the frames that every queued session can provide now.
    fn push(&mut self, pkt: &AudioPacket) -> Vec<f32> {
        let out_rate = self.rate;
        let out_ch = self.channels;
        let in_rate = pkt.rate.max(1);
        let in_ch = pkt.channels.max(1);
        let entry = self.sessions.entry(pkt.ssrc).or_insert_with(|| MixSession {
            in_rate,
            in_ch,
            resampler: LinearResampler::new(in_rate, out_rate, in_ch as usize, out_ch),
            pending: VecDeque::new(),
            last_seen: Instant::now(),
        });
        if entry.in_rate != in_rate || entry.in_ch != in_ch {
            // Sender restarted with a different format: start clean so the
            // old rate's samples are not replayed at the new one.
            *entry = MixSession {
                in_rate,
                in_ch,
                resampler: LinearResampler::new(in_rate, out_rate, in_ch as usize, out_ch),
                pending: VecDeque::new(),
                last_seen: Instant::now(),
            };
        }
        entry.last_seen = Instant::now();
        if pkt.gap_samples > 0 {
            let frames = (pkt.gap_samples.min(MAX_GAP_FRAMES) as f64 * out_rate as f64
                / in_rate as f64)
                .round() as usize;
            entry
                .pending
                .extend(std::iter::repeat(0.0).take(frames * out_ch));
        }
        for s in entry.resampler.process(&pkt.samples) {
            entry.pending.push_back(s);
        }
        // Bound latency if a session somehow runs far ahead of the others.
        let cap = 2 * out_rate as usize * out_ch;
        while entry.pending.len() > cap {
            entry.pending.pop_front();
        }
        self.mix_available()
    }

    /// Pop the frames every queued session can provide and sum them.
    fn mix_available(&mut self) -> Vec<f32> {
        let out_ch = self.channels;
        let frames = self
            .sessions
            .values()
            .filter(|s| s.pending.len() >= out_ch)
            .map(|s| s.pending.len() / out_ch)
            .min()
            .unwrap_or(0);
        let samples = frames * out_ch;
        if samples == 0 {
            return Vec::new();
        }
        let mut mixed = vec![0.0f32; samples];
        for session in self.sessions.values_mut() {
            let take = samples.min(session.pending.len());
            for (dst, src) in mixed.iter_mut().zip(session.pending.iter()).take(take) {
                *dst += *src;
            }
            session.pending.drain(..take);
            // A partial frame (should not happen) can never be played and
            // would otherwise pin the mix to zero frames forever.
            if session.pending.len() < out_ch {
                session.pending.clear();
            }
        }
        // Forget sessions that have been quiet for a while so a transient
        // stream cannot pin memory or the mix forever.
        let now = Instant::now();
        self.sessions
            .retain(|_, s| now.duration_since(s.last_seen) < Duration::from_secs(10));
        mixed
    }
}

/// Numbered continuation for a split recording: `monitor-1.wav` becomes
/// `monitor-1-2.wav`, leaving the original file intact.
fn continuation_path(base: &Path, index: u32) -> PathBuf {
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("monitor");
    match base.extension().and_then(|s| s.to_str()) {
        Some(ext) if !ext.is_empty() => base.with_file_name(format!("{stem}-{index}.{ext}")),
        _ => base.with_file_name(format!("{stem}-{index}")),
    }
}

/// Interleaved little-endian S16 samples, one buffer per RTP packet so a
/// player pipe is written in a single syscall.
fn pcm16le(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        out.extend_from_slice(&f32_to_i16_sat(s * 32768.0).to_le_bytes());
    }
    out
}

fn usage() {
    eprintln!(
        "monitor {}\n\
         usage: monitor [options] [config.conf]\n\
         \n\
           -s, --group NAME       radiod status group\n\
           -d, --data GROUP       audio multicast group (or config section with data=)\n\
           --ssrc HEX             select one stream SSRC (default: latch first)\n\
           -c, --channel NAME     config section to read data= from\n\
           --iface IFACE          network interface\n\
           --rate HZ              raw output rate (default 48000)\n\
           --channels N           raw output channels (default 2)\n\
           -o, --output FILE      WAV output file (default monitor-PID.wav)\n\
           --stdout               write decoded S16LE PCM at --rate/--channels\n\
           --exec CMD             pipe decoded S16LE PCM at --rate/--channels\n\
           --duration SEC         stop after this many seconds\n\
           --packets N            stop after N packets\n\
           --show-status          print periodic stream status\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut status = None;
    let mut data = None;
    let mut section = None;
    let mut iface = None;
    let mut rate = 48_000u32;
    let mut channels = 2u8;
    let mut output: Option<PathBuf> = None;
    let mut stdout = false;
    let mut exec = None;
    let mut duration = None;
    let mut max_packets: Option<u64> = None;
    let mut config: Option<PathBuf> = None;
    let mut show_status = false;
    let mut ssrc_filter: Option<u32> = None;

    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let need = |it: &mut std::iter::Skip<std::env::Args>| {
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
                println!("monitor {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-s" | "--group" | "--status" => status = Some(need(&mut it)),
            "--ssrc" => {
                let v = need(&mut it);
                ssrc_filter = parse_ssrc(&v);
                if ssrc_filter.is_none() {
                    eprintln!("monitor: invalid SSRC {v}");
                    exit(2);
                }
            }
            "-d" | "--data" => data = Some(need(&mut it)),
            "-c" | "--channel" => section = Some(need(&mut it)),
            "--iface" => iface = Some(need(&mut it)),
            "--rate" => rate = need(&mut it).parse().unwrap_or(rate),
            "--channels" => channels = need(&mut it).parse().unwrap_or(channels),
            "-o" | "--output" => output = Some(PathBuf::from(need(&mut it))),
            "--stdout" => stdout = true,
            "--exec" => exec = Some(need(&mut it)),
            "--duration" => duration = Some(need(&mut it).parse::<f64>().unwrap_or(0.0)),
            "--packets" => max_packets = need(&mut it).parse().ok(),
            "--show-status" => show_status = true,
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                usage();
                exit(2);
            }
            _ => config = Some(PathBuf::from(a)),
        }
    }

    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if status.is_none() {
                status = Some(d.get_string("global", "status", "radiod.local").to_string());
            }
            if data.is_none() {
                let sec = section.clone().unwrap_or_else(|| "default".into());
                if let Some(v) = d.get(&sec, "data") {
                    data = Some(v.to_string());
                } else if let Some(v) = d.get("global", "data") {
                    data = Some(v.to_string());
                }
            }
        }
    }
    let status_dest = status
        .as_deref()
        .and_then(|s| ka9q_radio::multicast::parse_dest(s, ka9q_radio::DEFAULT_STAT_PORT).ok());
    let Some(data_spec) = data else {
        eprintln!("monitor: no data group; use -d GROUP or -c SECTION with config");
        exit(2);
    };
    let dest: SocketAddr =
        match ka9q_radio::multicast::parse_dest(&data_spec, ka9q_radio::DEFAULT_RTP_PORT) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("monitor: {e}");
                exit(1);
            }
        };
    let mut stream =
        match AudioStream::join_with_status(dest, status_dest, iface.as_deref(), rate, channels) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("monitor: {e}");
                exit(1);
            }
        };

    let mut sink = match (&output, stdout, &exec) {
        (_, true, _) => Sink::RawStdout,
        (_, _, Some(cmd)) => {
            let mut parts = cmd.split_whitespace();
            let prog = parts.next().unwrap_or("aplay");
            match Command::new(prog).args(parts).stdin(Stdio::piped()).spawn() {
                Ok(c) => Sink::Pipe(c),
                Err(e) => {
                    eprintln!("monitor: cannot start {cmd}: {e}");
                    exit(1);
                }
            }
        }
        (Some(path), _, _) => Sink::Wav {
            base: path.clone(),
            path: path.clone(),
            writer: None,
            rate: 0,
            channels: 0,
            index: 1,
        },
        (None, _, _) => {
            let path = PathBuf::from(format!("monitor-{}.wav", std::process::id()));
            Sink::Wav {
                base: path.clone(),
                path,
                writer: None,
                rate: 0,
                channels: 0,
                index: 1,
            }
        }
    };

    let start = Instant::now();
    let mut packets = 0u64;
    let mut bytes = 0u64;
    let mut latched: Option<u32> = None;
    let mut announced = false;
    let raw_sink = stdout || exec.is_some();
    let mut mixer = if raw_sink {
        Some(RawMixer::new(rate, channels))
    } else {
        None
    };
    let mut last_report = Instant::now();
    loop {
        if let Some(d) = duration {
            if d > 0.0 && start.elapsed().as_secs_f64() >= d {
                break;
            }
        }
        match stream.recv() {
            Ok(Some(pkt)) => {
                if let Some(want) = ssrc_filter {
                    if pkt.ssrc != want {
                        continue;
                    }
                }
                if raw_sink {
                    // C monitor's pipe/PortAudio path sums every (unmuted)
                    // session at the configured DAC rate/channels.
                    if !announced {
                        announced = true;
                        eprintln!(
                            "monitor: writing decoded S16LE PCM ({} Hz, {} ch) to {}",
                            rate,
                            channels,
                            if stdout { "stdout" } else { "the exec pipe" }
                        );
                    }
                    packets += 1;
                    bytes += pkt.payload_len as u64;
                    let mixed = mixer.as_mut().unwrap().push(&pkt);
                    if !mixed.is_empty() && sink.write(&mixed, rate, channels).is_err() {
                        break;
                    }
                } else {
                    // A data group can carry several channels; latch one SSRC
                    // so their audio is never interleaved into one WAV file.
                    if let Some(want) = latched {
                        if pkt.ssrc != want {
                            continue;
                        }
                    } else {
                        latched = Some(pkt.ssrc);
                    }
                    packets += 1;
                    bytes += pkt.payload_len as u64;
                    // Fill network loss / sender discontinuities with silence
                    // so the recorded timeline stays aligned with timestamps.
                    if pkt.gap_samples > 0 {
                        let silence = gap_silence(pkt.gap_samples, pkt.channels, MAX_GAP_FRAMES);
                        if sink.write(&silence, pkt.rate, pkt.channels).is_err() {
                            break;
                        }
                    }
                    if sink.write(&pkt.samples, pkt.rate, pkt.channels).is_err() {
                        break;
                    }
                }
                if show_status && packets % 50 == 0 {
                    eprintln!(
                        "monitor: ssrc {:08x} pt {} {} Hz {} ch {} samples",
                        pkt.ssrc,
                        pkt.payload_type,
                        pkt.rate,
                        pkt.channels,
                        pkt.samples.len()
                    );
                }
                if let Some(max) = max_packets {
                    if packets >= max {
                        break;
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("monitor: {e}");
                break;
            }
        }
        if last_report.elapsed() >= Duration::from_secs(5) {
            last_report = Instant::now();
            if packets > 0 {
                eprintln!(
                    "monitor: {} packets, {} bytes, {:.1} kb/s, ssrc {:08x}",
                    packets,
                    bytes,
                    bytes as f64 * 8.0 / start.elapsed().as_secs_f64().max(0.001) / 1000.0,
                    stream.ssrc
                );
            }
        }
    }
    let _ = sink.finish();
    eprintln!(
        "monitor: {} packets, {} bytes, {:.1} s",
        packets,
        bytes,
        start.elapsed().as_secs_f64()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ka9q_radio::audio::WavInfo;

    #[test]
    fn wav_continuation_keeps_the_base_recording() {
        assert_eq!(
            continuation_path(Path::new("monitor-123.wav"), 2),
            PathBuf::from("monitor-123-2.wav")
        );
        assert_eq!(
            continuation_path(Path::new("/tmp/capture.WAV"), 3),
            PathBuf::from("/tmp/capture-3.WAV")
        );
        // No extension: append the counter to the whole name.
        assert_eq!(
            continuation_path(Path::new("capture"), 2),
            PathBuf::from("capture-2")
        );
    }

    #[test]
    fn pcm16le_is_saturated_little_endian() {
        let bytes = pcm16le(&[0.0, 1.0, -1.0, 2.0]);
        assert_eq!(bytes.len(), 8);
        assert_eq!(&bytes[0..2], &0i16.to_le_bytes());
        assert_eq!(&bytes[2..4], &32767i16.to_le_bytes());
        assert_eq!(&bytes[4..6], &(-32767i16).to_le_bytes());
        assert_eq!(&bytes[6..8], &32767i16.to_le_bytes());
    }

    #[test]
    fn wav_sink_restarts_into_a_numbered_file_on_rate_change() {
        let dir = std::env::temp_dir().join(format!("ka9q-monitor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("capture.wav");
        let mut sink = Sink::Wav {
            base: base.clone(),
            path: base.clone(),
            writer: None,
            rate: 0,
            channels: 0,
            index: 1,
        };
        sink.write(&[0.25, -0.25], 48_000, 2).unwrap();
        // A sender restart changes the stream parameters.
        sink.write(&[0.5], 24_000, 1).unwrap();
        sink.finish().unwrap();

        let second = dir.join("capture-2.wav");
        assert!(base.exists(), "first recording missing");
        assert!(second.exists(), "continuation recording missing");

        let mut f = std::fs::File::open(&base).unwrap();
        let first = WavInfo::read(&mut f).unwrap();
        assert_eq!(first.sample_rate, 48_000);
        assert_eq!(first.channels, 2);

        let mut f = std::fs::File::open(&second).unwrap();
        let next = WavInfo::read(&mut f).unwrap();
        assert_eq!(next.sample_rate, 24_000);
        assert_eq!(next.channels, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn raw_packet(ssrc: u32, rate: u32, channels: u8, frames: usize, value: f32) -> AudioPacket {
        AudioPacket {
            source: "127.0.0.1:5004".parse().unwrap(),
            ssrc,
            payload_type: 113,
            sequence: 1,
            timestamp: 0,
            marker: false,
            rate,
            channels,
            encoding: ka9q_radio::rtp::Encoding::S16Be,
            samples: vec![value; frames * channels as usize],
            payload_len: frames * channels as usize * 2,
            payload: Vec::new(),
            gap_samples: 0,
        }
    }

    #[test]
    fn raw_mixer_resamples_and_converts_channels() {
        // 20 ms of 24 kHz mono into a 48 kHz stereo pipe: 960 output frames
        // and each mono sample duplicated into both channels.
        let mut m = RawMixer::new(48_000, 2);
        let out = m.push(&raw_packet(1, 24_000, 1, 480, 0.25));
        assert_eq!(out.len(), 960 * 2);
        assert!(out.iter().all(|s| (*s - 0.25).abs() < 1e-6));
        // 48 kHz stereo input passes through unchanged.
        let mut m = RawMixer::new(48_000, 2);
        let out = m.push(&raw_packet(1, 48_000, 2, 960, -0.5));
        assert_eq!(out.len(), 960 * 2);
        assert!(out.iter().all(|s| (*s + 0.5).abs() < 1e-6));
        // A mono pipe averages the two input channels.
        let mut m = RawMixer::new(24_000, 1);
        let out = m.push(&raw_packet(1, 48_000, 2, 960, 0.5));
        assert_eq!(out.len(), 480);
    }

    #[test]
    fn raw_mixer_sums_sessions() {
        let mut m = RawMixer::new(48_000, 2);
        for ssrc in [0x11, 0x22] {
            m.sessions.insert(
                ssrc,
                MixSession {
                    in_rate: 48_000,
                    in_ch: 2,
                    resampler: LinearResampler::new(48_000, 48_000, 2, 2),
                    pending: VecDeque::from(vec![0.25f32; 16]),
                    last_seen: Instant::now(),
                },
            );
        }
        let out = m.mix_available();
        assert_eq!(out.len(), 16);
        assert!(out.iter().all(|s| (*s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn raw_mixer_pads_only_the_missing_frames() {
        let mut m = RawMixer::new(48_000, 1);
        let mut p = raw_packet(1, 24_000, 1, 480, 0.0);
        p.gap_samples = 240; // 10 ms at 24 kHz -> 480 frames at 48 kHz
        let out = m.push(&p);
        // 480 silence frames + 480 input frames resampled to 960 at 48 kHz.
        assert_eq!(out.len(), 480 + 960);
        assert!(out.iter().all(|s| *s == 0.0));
        // Bogus multi-second jumps are capped like the other tools.
        let mut m = RawMixer::new(48_000, 1);
        let mut p = raw_packet(1, 48_000, 1, 1, 0.0);
        p.gap_samples = u32::MAX;
        let out = m.push(&p);
        assert_eq!(out.len(), MAX_GAP_FRAMES as usize + 1);
    }
}
