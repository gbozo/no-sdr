//! `pcmcat` — copy an RTP PCM stream to stdout (or a child process).
//!
//! The C version is obsolete in favour of `pcmrecord --stdout`, but it is
//! still useful for piping a single stream.  The exact RTP payload bytes are
//! written unchanged (after byte swapping, see below), with opus/padding
//! untouched.  Options mirror the C tool: `-s/--ssrc`, `-q/--quiet`,
//! `-v/--verbose` and `-V/--version`.
//!
//! Behaviour follows `pcmcat.c`:
//! * the first SSRC seen is latched unless `-s SSRC` selects one up front;
//! * 16-bit big-endian PCM (`s16be`, including static payload types 10/11)
//!   is byte-swapped to host order by default, exactly like C's automatic
//!   `Byteswap` guess, and an explicit `-b 0|1` overrides that choice;
//! * silence is inserted only for a *forward RTP sequence gap* (with a
//!   timestamp delta telling us how many frames were lost), never for a
//!   timestamp jump that keeps the sequence contiguous.

use std::io::Write;
use std::net::SocketAddr;
use std::process::{exit, Command, Stdio};

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::parse_ssrc;
use ka9q_radio::netaudio::{AudioPacket, AudioStream, MAX_GAP_FRAMES};
use ka9q_radio::record::payload_frame_bytes;
use ka9q_radio::rtp::Encoding;

fn usage() {
    eprintln!(
        "pcmcat {}\n\
         usage: pcmcat [-h] [-v] [-q] [-s SSRC] [-b 0|1] [--exec CMD] [-d GROUP] [config.conf]\n\
         mcast_address may also be given as a positional argument\n",
        ka9q_radio::VERSION
    );
}

/// Should this payload have its 16-bit words swapped to host order?
///
/// `None` means "use the C default": only big-endian 16-bit PCM (payload
/// types 10/11 and their `s16be` encoding) is swapped.  `Some(true/false)`
/// comes from `-b` and overrides the guess.
fn wants_byteswap(explicit: Option<bool>, encoding: Encoding) -> bool {
    explicit.unwrap_or(matches!(encoding, Encoding::S16Be))
}

/// Swap 16-bit words in place, ignoring an odd trailing byte (C divides the
/// payload by two and writes `size / 2` samples).
fn byteswap_s16(payload: &mut [u8]) {
    for pair in payload.chunks_exact_mut(2) {
        pair.swap(0, 1);
    }
}

/// Per-stream sequence/timestamp state used to decide whether silence is
/// needed, following C `pcmcat.c`'s `last_header`/`last_size` bookkeeping.
#[derive(Default)]
struct CatState {
    last_seq: Option<u16>,
    last_timestamp: u32,
    last_frames: u32,
}

impl CatState {
    /// Frames of silence to insert before `packet`.
    ///
    /// C only pads when `seq_change > 1` (a packet was actually lost).  A
    /// timestamp jump with a contiguous sequence number is either a sender
    /// restart or clock weirdness and is *not* padded.  The number of frames
    /// is the timestamp advance beyond the previous packet's own duration,
    /// capped like every other tool.  `frame_bytes` comes from the payload
    /// encoding/channel count; compressed payloads have no frame size and are
    /// never padded.
    fn padding_frames(&mut self, packet: &AudioPacket, frame_bytes: Option<usize>) -> u32 {
        let mut pad = 0;
        if let Some(prev) = self.last_seq {
            let seq_change = packet.sequence.wrapping_sub(prev) as i16;
            if !packet.marker && seq_change > 1 && frame_bytes.is_some() {
                let delta = packet.timestamp.wrapping_sub(self.last_timestamp) as i32;
                let time_step = delta - self.last_frames as i32;
                if time_step > 0 {
                    pad = (time_step as u32).min(MAX_GAP_FRAMES);
                }
            }
        }
        self.last_seq = Some(packet.sequence);
        self.last_timestamp = packet.timestamp;
        self.last_frames = frame_bytes
            .filter(|b| *b > 0)
            .map(|b| (packet.payload.len() / b) as u32)
            .unwrap_or(0);
        pad
    }
}

/// Remember the SSRC of the first stream and reject all others unless `-s`
/// was given, matching C's `Pcmstream.ssrc` latch.
fn accept_ssrc(filter: Option<u32>, latched: &mut Option<u32>, ssrc: u32) -> bool {
    if let Some(want) = filter {
        return ssrc == want;
    }
    if let Some(want) = *latched {
        return ssrc == want;
    }
    if ssrc == 0 {
        return false;
    }
    *latched = Some(ssrc);
    true
}

fn main() {
    let mut data = None;
    let mut iface = None;
    let mut rate = 24_000u32;
    let mut channels = 1u8;
    let mut exec = None;
    let mut config = None;
    let mut ssrc_filter: Option<u32> = None;
    let mut byte_order: Option<bool> = None; // true = big endian
    let mut quiet = false;
    let mut verbose = 0u8;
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
                println!("pcmcat {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-v" | "--verbose" => verbose += 1,
            "-q" | "--quiet" => quiet = true,
            "-s" | "--ssrc" => {
                let v = need();
                match parse_ssrc(&v) {
                    Some(s) => ssrc_filter = Some(s),
                    None => {
                        eprintln!("pcmcat: invalid SSRC {v}");
                        exit(2);
                    }
                }
            }
            "-b" | "--byteswap" => {
                // C's -b argument selects byte order explicitly; without it
                // the RTP payload type decides.
                byte_order = Some(need().trim() != "0");
            }
            "-d" | "--data" => data = Some(need()),
            "--iface" => iface = Some(need()),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--channels" => channels = need().parse().unwrap_or(channels),
            "--exec" => exec = Some(need()),
            _ if a.starts_with('-') => {
                eprintln!("pcmcat: unknown option {a}");
                usage();
                exit(2);
            }
            _ => {
                if data.is_some() {
                    eprintln!("pcmcat: only one multicast address may be given");
                    exit(2);
                }
                // The C tool takes the multicast address as a positional
                // argument; keep accepting an INI path as a convenience.
                if a.ends_with(".conf") || a.ends_with(".ini") {
                    config = Some(std::path::PathBuf::from(a));
                } else {
                    data = Some(a);
                }
            }
        }
    }
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if data.is_none() {
                data = d
                    .get("default", "data")
                    .map(str::to_string)
                    .or_else(|| d.get("global", "data").map(str::to_string));
            }
        }
    }
    // C treats `-s 0` as "no filter" (`Ssrc != 0 && ...`).
    if ssrc_filter == Some(0) {
        ssrc_filter = None;
    }
    let Some(spec) = data else {
        eprintln!("pcmcat: no data group");
        exit(2);
    };
    let dest: SocketAddr = ka9q_radio::multicast::parse_dest(&spec, ka9q_radio::DEFAULT_RTP_PORT)
        .unwrap_or_else(|e| {
            eprintln!("pcmcat: {e}");
            exit(1)
        });
    let mut stream =
        AudioStream::join(dest, iface.as_deref(), rate, channels).unwrap_or_else(|e| {
            eprintln!("pcmcat: {e}");
            exit(1)
        });
    // `AudioPacket::payload` is empty unless exact-payload capture is on, and
    // pcmcat's entire job is forwarding the RTP payload verbatim.  Opus needs
    // no decoding here (the raw packets are the output), so skip it.
    stream.set_raw_payload(true);
    stream.set_decode_opus_in_raw(false);
    let mut child = exec.map(|cmd| {
        let mut parts = cmd.split_whitespace();
        let prog = parts.next().unwrap_or("aplay");
        Command::new(prog)
            .args(parts)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| {
                eprintln!("pcmcat: {cmd}: {e}");
                exit(1)
            })
    });
    let mut first = true;
    let mut latched: Option<u32> = None;
    let mut state = CatState::default();
    loop {
        match stream.recv() {
            Ok(Some(pkt)) => {
                if !accept_ssrc(ssrc_filter, &mut latched, pkt.ssrc) {
                    continue;
                }
                if first && !quiet {
                    eprintln!(
                        "pcmcat: new session from ssrc {:08x}, payload type {}, {} Hz, {} channel(s), {}",
                        pkt.ssrc,
                        pkt.payload_type,
                        pkt.rate,
                        pkt.channels,
                        stream.encoding.name()
                    );
                    first = false;
                }
                if verbose > 1 {
                    eprintln!(
                        "pcmcat: seq {} ts {} pt {} {} payload bytes",
                        pkt.sequence,
                        pkt.timestamp,
                        pkt.payload_type,
                        pkt.payload.len()
                    );
                }
                let mut payload = pkt.payload.clone();
                if wants_byteswap(byte_order, pkt.encoding) {
                    byteswap_s16(&mut payload);
                }
                // Fill a forward sequence gap with silence like the C
                // pcmcat, but cap it at a fixed frame count (the C tool uses
                // FULL_SAMPRATE, i.e. one second, which is far too much).
                let frame_bytes = payload_frame_bytes(pkt.encoding, pkt.channels);
                let gap = state.padding_frames(&pkt, frame_bytes);
                if gap > 0 {
                    if let Some(frame_bytes) = frame_bytes {
                        let zeros = vec![0u8; gap as usize * frame_bytes];
                        if !emit_bytes(&zeros, &mut child) {
                            return;
                        }
                    }
                }
                if !emit_bytes(&payload, &mut child) {
                    return;
                }
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
    if let Some(mut c) = child {
        drop(c.stdin.take());
        let _ = c.wait();
    }
}

/// Write the RTP payload unchanged to the child or stdout.
fn emit_bytes(payload: &[u8], child: &mut Option<std::process::Child>) -> bool {
    if let Some(c) = child {
        if let Some(stdin) = &mut c.stdin {
            let _ = stdin.write_all(payload);
            let _ = stdin.flush();
        }
        true
    } else {
        let mut out = std::io::stdout().lock();
        if out.write_all(payload).is_err() {
            return false;
        }
        let _ = out.flush();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddrV4};

    fn packet(seq: u16, marker: bool, timestamp: u32, frames: usize) -> AudioPacket {
        AudioPacket {
            source: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5004)),
            ssrc: 0x1234_5678,
            payload_type: 113,
            sequence: seq,
            timestamp,
            marker,
            rate: 48_000,
            channels: 2,
            encoding: Encoding::S16Be,
            samples: Vec::new(),
            payload_len: frames * 4,
            payload: vec![0; frames * 4],
            gap_samples: 0,
        }
    }

    #[test]
    fn byteswap_defaults_to_s16be_only() {
        assert!(wants_byteswap(None, Encoding::S16Be));
        assert!(!wants_byteswap(None, Encoding::S16Le));
        assert!(!wants_byteswap(None, Encoding::Opus));
        // -b overrides the automatic choice in both directions.
        assert!(wants_byteswap(Some(true), Encoding::S16Le));
        assert!(!wants_byteswap(Some(false), Encoding::S16Be));
    }

    #[test]
    fn byteswap_swaps_words_and_keeps_tail() {
        let mut b = [0x12, 0x34, 0xab];
        byteswap_s16(&mut b);
        assert_eq!(b, [0x34, 0x12, 0xab]);
    }

    #[test]
    fn padding_requires_a_forward_sequence_gap() {
        let fb = Some(4);
        let mut st = CatState::default();
        // First packet: nothing known, no padding.
        assert_eq!(st.padding_frames(&packet(100, false, 0, 160), fb), 0);
        // Contiguous sequence with a timestamp jump (sender restart or clock
        // correction): C does not pad this.
        assert_eq!(st.padding_frames(&packet(101, false, 10_000, 160), fb), 0);
        // Lost packet: ts advances by two packet durations, so one packet's
        // worth of frames is missing.
        assert_eq!(st.padding_frames(&packet(103, false, 10_320, 160), fb), 160);
        // Marker frames are discontinuities the sender already accounted for.
        assert_eq!(st.padding_frames(&packet(105, true, 10_960, 160), fb), 0);
        // Duplicates/reordering never pad.
        assert_eq!(st.padding_frames(&packet(104, false, 10_640, 160), fb), 0);
        // A forward gap with no usable timestamp delta yields no padding.
        assert_eq!(st.padding_frames(&packet(106, false, 10_640, 160), fb), 0);
        // Compressed payloads have no frame size, so there is nothing to pad.
        let mut st = CatState::default();
        assert_eq!(st.padding_frames(&packet(1, false, 0, 0), None), 0);
        assert_eq!(st.padding_frames(&packet(3, false, 320, 0), None), 0);
    }

    #[test]
    fn padding_is_bounded() {
        let mut st = CatState::default();
        let _ = st.padding_frames(&packet(1, false, 0, 1), Some(4));
        assert_eq!(
            st.padding_frames(&packet(3, false, 1_000_000, 1), Some(4)),
            MAX_GAP_FRAMES
        );
    }

    #[test]
    fn first_ssrc_is_latched() {
        let mut latched = None;
        assert!(accept_ssrc(None, &mut latched, 0x1111));
        assert_eq!(latched, Some(0x1111));
        assert!(!accept_ssrc(None, &mut latched, 0x2222));
        // SSRC 0 is invalid and must not become the latch.
        let mut fresh = None;
        assert!(!accept_ssrc(None, &mut fresh, 0));
        assert_eq!(fresh, None);
        // An explicit -s overrides latching.
        assert!(accept_ssrc(Some(0x3333), &mut fresh, 0x3333));
        assert!(!accept_ssrc(Some(0x3333), &mut fresh, 0x4444));
    }
}
