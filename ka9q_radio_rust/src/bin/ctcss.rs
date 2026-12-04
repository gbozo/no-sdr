//! `ctcss` — CTCSS/PL tone table, generator and detector.

use std::fs::File;
use std::process::exit;

use ka9q_radio::audio::{write_wav_16, WavInfo};
use ka9q_radio::dsp::iir::Goertzel;
use ka9q_radio::util::f32_to_i16_sat;

pub const TONES: [f32; 50] = [
    67.0, 69.3, 71.9, 74.4, 77.0, 79.7, 82.5, 85.4, 88.5, 91.5, 94.8, 97.4, 100.0, 103.5, 107.2,
    110.9, 114.8, 118.8, 123.0, 127.3, 131.8, 136.5, 141.3, 146.2, 151.4, 156.7, 159.8, 162.2,
    165.5, 167.9, 171.3, 173.8, 177.3, 179.9, 183.5, 186.2, 189.9, 192.8, 196.6, 199.5, 203.5,
    206.5, 210.7, 218.1, 225.7, 229.1, 233.6, 241.8, 250.3, 254.1,
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|s| s == "-h" || s == "--help") {
        eprintln!(
            "ctcss {}\n\
             usage:\n\
               ctcss --list\n\
               ctcss --generate FREQ --rate HZ --duration SEC --output FILE\n\
               ctcss --detect FILE\n",
            ka9q_radio::VERSION
        );
        return;
    }
    if args.iter().any(|s| s == "--list") {
        for t in TONES {
            println!("{t:.1}");
        }
        return;
    }
    let get = |name: &str| -> Option<String> {
        args.iter()
            .position(|s| s == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    if let Some(path) = get("--detect") {
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("ctcss: {path}: {e}");
                exit(1);
            }
        };
        let info = match WavInfo::read(&mut f) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("ctcss: {path}: {e}");
                exit(1);
            }
        };
        let samples = match info.read_samples(&mut f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("ctcss: {path}: {e}");
                exit(1);
            }
        };
        let ch = info.channels.max(1) as usize;
        let mono: Vec<f32> = samples.chunks(ch).map(|c| c[0]).collect();
        let fs = info.sample_rate as f32;
        let mut best = (0.0f32, 0.0f32);
        for t in TONES {
            if t >= fs / 2.0 {
                continue;
            }
            let mut g = Goertzel::new(t / fs);
            for &x in &mono {
                g.update(x);
            }
            let mag = g.output().norm();
            if mag > best.1 {
                best = (t, mag);
            }
        }
        println!("detected {:.1} Hz (magnitude {:.3})", best.0, best.1);
        return;
    }
    if let Some(tone) = get("--generate") {
        let tone: f32 = tone.parse().unwrap_or(100.0);
        let rate: u32 = get("--rate").and_then(|s| s.parse().ok()).unwrap_or(24_000);
        let duration: f32 = get("--duration")
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.0);
        let out = get("--output").unwrap_or_else(|| "ctcss.wav".into());
        let amp: f32 = get("--amplitude")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.2);
        let n = (rate as f32 * duration) as usize;
        let mut samples = Vec::with_capacity(n);
        for i in 0..n {
            let a = std::f32::consts::TAU * tone * i as f32 / rate as f32;
            samples.push(f32_to_i16_sat(a.sin() * amp * 32768.0));
        }
        if let Err(e) = write_wav_16(&out, 1, rate, &samples) {
            eprintln!("ctcss: {out}: {e}");
            exit(1);
        }
        println!("wrote {out}: {tone:.1} Hz, {rate} Hz, {duration:.2} s");
        return;
    }
    eprintln!("ctcss: nothing to do");
}
