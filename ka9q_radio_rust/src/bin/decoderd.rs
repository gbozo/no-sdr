//! `decoderd` — native WSJT-family decoder for a PCM RTP stream.
//!
//! This replaces the external `jt9`/`wsprd` helper programs used by the C
//! ka9q-radio tree.  Point a radiod USB channel at the mode's standard audio
//! passband (12 kHz), feed that RTP group here, and decoded messages are
//! printed as `mode freq snr text` lines.

use std::process::exit;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ka9q_radio::audio::{stereo_to_mono, LinearResampler};
use ka9q_radio::multicast::parse_dest;
use ka9q_radio::netaudio::AudioStream;
use mfsk_core::prelude::{AnyDecoder, DecodeParams, Mode};

/// mfsk-core and every `slot_samples_12k` value are defined at 12 kHz.
const DECODE_RATE: u32 = 12_000;

/// Samples of leading silence needed to put the first decoder slot on the next
/// UTC boundary.  Slots are always sized in the 12 kHz decoder domain; input
/// at any other rate is resampled before it is added to `audio`.
fn slot_pad(now_s: f64, period_s: f64, slot: usize) -> usize {
    if !(period_s > 0.0) || slot == 0 || !now_s.is_finite() {
        return 0;
    }
    let into_slot = now_s.rem_euclid(period_s);
    if into_slot < 1e-6 {
        // Exactly (or effectively) on a boundary: this slot starts now.
        return 0;
    }
    (((period_s - into_slot) * DECODE_RATE as f64).round() as usize) % slot
}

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
    // Align the first accumulation to a UTC slot boundary.  `audio` is kept
    // in the 12 kHz decoder domain; packets at any other rate are resampled
    // as they arrive.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let pad = slot_pad(now, period_s, slot);
    eprintln!(
        "decoderd: {} on {} ({} samples/slot at 12 kHz, {:.1} s period)",
        mode_name.to_uppercase(),
        spec,
        slot,
        period_s
    );
    let mut audio: Vec<i16> = vec![0; pad.min(slot)];
    let mut decoder = AnyDecoder::new(mode, DecodeParams::for_band((100.0, 3000.0)));
    let mut resampler: Option<(u32, LinearResampler)> = None;
    let mut slots = 0u64;
    loop {
        match stream.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(pkt)) => {
                let mono = if pkt.channels == 2 {
                    stereo_to_mono(&pkt.samples)
                } else {
                    pkt.samples.clone()
                };
                // AudioStream learns the real rate from status beacons, so
                // size/resample from the packet's rate rather than the
                // --rate fallback.
                let input_rate = pkt.rate.max(1);
                let resampled: Vec<f32>;
                let mono: &[f32] = if input_rate == DECODE_RATE {
                    &mono
                } else {
                    if resampler.as_ref().map(|(rate, _)| *rate) != Some(input_rate) {
                        resampler = Some((
                            input_rate,
                            LinearResampler::new(input_rate, DECODE_RATE, 1, 1),
                        ));
                    }
                    resampled = resampler
                        .as_mut()
                        .expect("resampler installed above")
                        .1
                        .process(&mono);
                    &resampled
                };
                for &s in mono {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_pad_aligns_to_the_next_utc_boundary() {
        let slot = 180_000; // 15 s at 12 kHz
        assert_eq!(slot_pad(0.0, 15.0, slot), 0);
        assert_eq!(slot_pad(15.0, 15.0, slot), 0);
        assert_eq!(slot_pad(7.5, 15.0, slot), 90_000);
        assert_eq!(slot_pad(14.999, 15.0, slot), 12);
        assert_eq!(slot_pad(0.5, 7.5, 90_000), 84_000);
    }

    #[test]
    fn slot_pad_is_bounded_by_the_slot_length() {
        assert_eq!(slot_pad(f64::NAN, 15.0, 100), 0);
        assert_eq!(slot_pad(1.0, 0.0, 100), 0);
        assert_eq!(slot_pad(1.0, 15.0, 0), 0);
        assert!(slot_pad(14.999_999, 15.0, 180_000) < 180_000);
    }

    #[test]
    fn input_slot_is_resampled_to_the_12k_slot_length() {
        let slot = 180_000usize;
        for rate in [8_000u32, 16_000, 24_000, 44_100, 48_000] {
            let input_len = (slot as u64 * rate as u64 / DECODE_RATE as u64) as usize;
            let mut resampler = LinearResampler::new(rate, DECODE_RATE, 1, 1);
            let out = resampler.process(&vec![0.0f32; input_len]);
            assert!(
                (out.len() as i64 - slot as i64).abs() <= 2,
                "rate {rate}: {} output samples for a {slot}-sample slot",
                out.len()
            );
        }
    }
}
