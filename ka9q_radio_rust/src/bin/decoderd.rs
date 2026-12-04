//! `decoderd` — native WSJT-family decoder for a PCM RTP stream.
//!
//! This replaces the external `jt9`/`wsprd` helper programs used by the C
//! ka9q-radio tree.  Point a radiod USB channel at the mode's standard audio
//! passband (12 kHz), feed that RTP group here, and decoded messages are
//! printed as `mode freq snr text` lines.

use std::process::exit;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ka9q_radio::audio::stereo_to_mono;
use ka9q_radio::multicast::parse_dest;
use ka9q_radio::netaudio::AudioStream;
use mfsk_core::prelude::{AnyDecoder, DecodeParams, Mode};

fn usage() {
    eprintln!(
        "decoderd {}\n\
         usage: decoderd -I PCM_GROUP [--mode ft8|ft4|fst4|q65|jt65|jt9|wspr|msk144]\n\
           -I, --pcm-in GROUP   input 12 kHz PCM multicast group\n\
           --mode MODE          decoder mode (default ft8)\n\
           --rate HZ            input sample rate (default 12000)\n\
           --iface IFACE\n\
           --all                print every row, including low-confidence ones\n",
        ka9q_radio::VERSION
    );
}

fn parse_mode(s: &str) -> Option<Mode> {
    let want = s.to_ascii_lowercase();
    Mode::ALL.iter().copied().find(|m| {
        let n = m.name().to_ascii_lowercase();
        n == want || n.starts_with(&want) || n.replace('-', "").starts_with(&want)
    })
}

fn main() {
    let mut input = None;
    let mut mode_name = "ft8".to_string();
    let mut rate = 12_000u32;
    let mut iface = None;
    let mut all = false;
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
                println!("decoderd {}", ka9q_radio::VERSION);
                exit(0);
            }
            "-I" | "--pcm-in" => input = Some(need()),
            "--mode" => mode_name = need(),
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--iface" => iface = Some(need()),
            "--all" => all = true,
            _ => input = Some(a),
        }
    }
    let Some(spec) = input else {
        eprintln!("decoderd: --pcm-in is required");
        exit(2);
    };
    let Some(mode) = parse_mode(&mode_name) else {
        eprintln!("decoderd: unknown mode {mode_name}");
        exit(2);
    };
    let dest = parse_dest(&spec, 5004).unwrap_or_else(|e| {
        eprintln!("decoderd: {e}");
        exit(1);
    });
    let mut stream = AudioStream::join(dest, iface.as_deref(), rate, 1).unwrap_or_else(|e| {
        eprintln!("decoderd: {e}");
        exit(1);
    });
    let slot = mode.meta().slot_samples_12k as usize;
    let period_s = mode.meta().t_slot_s as f64;
    // Align the first accumulation to a UTC slot boundary.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let into_slot = now % period_s;
    let pad = ((period_s - into_slot) * 12_000.0) as usize % slot;
    eprintln!(
        "decoderd: {} on {} ({} samples/slot, {:.1} s period)",
        mode_name.to_uppercase(),
        spec,
        slot,
        period_s
    );
    let mut audio: Vec<i16> = vec![0; pad.min(slot)];
    let mut decoder = AnyDecoder::new(mode, DecodeParams::for_band((100.0, 3000.0)));
    let mut slots = 0u64;
    loop {
        match stream.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(pkt)) => {
                let mono = if pkt.channels == 2 {
                    stereo_to_mono(&pkt.samples)
                } else {
                    pkt.samples.clone()
                };
                for s in mono {
                    audio.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
                }
                if audio.len() >= slot {
                    let mut this: Vec<i16> = audio.drain(..slot).collect();
                    if this.len() < slot {
                        this.resize(slot, 0);
                    }
                    slots += 1;
                    let result = decoder.decode_i16(&this, Some(slots as i64));
                    for row in result.rows {
                        let d = row.decoded;
                        if all || row.detail.hard_errors.unwrap_or(0) == 0 {
                            println!(
                                "{} {:7.1} Hz {:5.1} dB dt {:+.2} {}",
                                mode_name.to_uppercase(),
                                d.freq_hz,
                                d.snr_db,
                                d.dt_sec,
                                d.text
                            );
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("decoderd: {e}");
                break;
            }
        }
    }
}
