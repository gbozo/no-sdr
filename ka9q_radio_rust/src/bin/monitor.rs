//! `monitor` — receive and record an audio RTP stream.
//!
//! The C version plays audio through PortAudio.  This port records to a WAV
//! file, writes decoded PCM to stdout, or pipes decoded PCM into a player
//! process (`--exec 'aplay -f S16_LE -r 48000 -c 2'`), which keeps the build
//! free of audio-backend dependencies.
//!
//! `--stdout` and `--exec` always emit **decoded 16-bit little-endian PCM**
//! (interleaved, at the stream's advertised sample rate and channel count) —
//! the same samples the WAV path records, and what C `monitor`'s `--pipe`
//! output writes.  They never emit raw RTP payloads, so PCM encodings
//! (S16/F32/mu-law/A-law) and Opus streams both produce audible audio.

use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{exit, Command, Stdio};
use std::time::{Duration, Instant};

use ka9q_radio::audio::WavWriter;
use ka9q_radio::config::Dictionary;
use ka9q_radio::control::parse_ssrc;
use ka9q_radio::netaudio::{gap_silence, AudioStream, MAX_GAP_FRAMES};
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
           --rate HZ              fallback sample rate (default 48000)\n\
           --channels N           fallback channel count (default 2)\n\
           -o, --output FILE      WAV output file (default monitor-PID.wav)\n\
           --stdout               write decoded S16LE PCM to stdout\n\
           --exec CMD             pipe decoded S16LE PCM to a process\n\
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
    let mut last_report = Instant::now();
    loop {
        if let Some(d) = duration {
            if d > 0.0 && start.elapsed().as_secs_f64() >= d {
                break;
            }
        }
        match stream.recv() {
            Ok(Some(pkt)) => {
                // A data group can carry several channels; latch one SSRC so
                // their audio is never interleaved into one sink.
                if let Some(want) = ssrc_filter {
                    if pkt.ssrc != want {
                        continue;
                    }
                } else if let Some(want) = latched {
                    if pkt.ssrc != want {
                        continue;
                    }
                } else {
                    latched = Some(pkt.ssrc);
                }
                if raw_sink && !announced {
                    announced = true;
                    eprintln!(
                        "monitor: writing decoded S16LE PCM ({} Hz, {} ch) to {}",
                        pkt.rate,
                        pkt.channels,
                        if stdout { "stdout" } else { "the exec pipe" }
                    );
                }
                packets += 1;
                bytes += pkt.payload_len as u64;
                // Both raw sinks and the WAV sink receive decoded samples, so
                // stdout/exec can never be silent just because raw payload
                // capture is off (and Opus is decoded for them too).
                // Fill network loss / sender discontinuities with silence so
                // the recorded/streamed timeline stays aligned with timestamps.
                if pkt.gap_samples > 0 {
                    let silence = gap_silence(pkt.gap_samples, pkt.channels, MAX_GAP_FRAMES);
                    if sink.write(&silence, pkt.rate, pkt.channels).is_err() {
                        break;
                    }
                }
                if sink.write(&pkt.samples, pkt.rate, pkt.channels).is_err() {
                    break;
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
}
