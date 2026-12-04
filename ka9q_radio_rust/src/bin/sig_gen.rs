//! `sig_gen` — standalone synthetic IQ generator (noise + carriers).

use std::fs::File;
use std::io::Write;
use std::process::exit;

use ka9q_radio::frontend::sig_gen::{SigGen, SigGenConfig};
use ka9q_radio::frontend::Source;
use ka9q_radio::util::f32_to_i16_sat;
use num_complex::Complex32;

fn main() {
    let mut rate = 2_400_000.0;
    let mut freq = 100_000_000.0;
    let mut tones: Vec<(f64, f32)> = vec![(0.0, 0.5)];
    let mut noise = 0.02f32;
    let mut real = false;
    let mut duration = 1.0f64;
    let mut output: Option<String> = None;
    let mut s16 = true;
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
                println!(
                    "usage: sig_gen [--rate HZ] [--freq HZ] [--tone HZ] [--noise A] \
                     [--real] [--duration SEC] [--output FILE] [--f32]"
                );
                exit(0);
            }
            "--rate" => rate = need().parse().unwrap_or(rate),
            "--freq" => freq = need().parse().unwrap_or(freq),
            "--tone" => {
                let v = need();
                tones = v
                    .split(',')
                    .filter_map(|s| s.parse::<f64>().ok())
                    .map(|f| (f, 0.5))
                    .collect();
            }
            "--noise" => noise = need().parse().unwrap_or(noise),
            "--real" => real = true,
            "--duration" => duration = need().parse().unwrap_or(duration),
            "--output" => output = Some(need()),
            "--f32" => s16 = false,
            _ => {}
        }
    }
    let cfg = SigGenConfig {
        tones,
        noise,
        real,
        seed: 1,
        ..Default::default()
    };
    let mut src = SigGen::new(cfg, rate, freq);
    let total = (rate * duration) as usize;
    let mut out: Box<dyn Write> = match &output {
        Some(path) => match File::create(path) {
            Ok(f) => Box::new(std::io::BufWriter::new(f)),
            Err(e) => {
                eprintln!("sig_gen: {path}: {e}");
                exit(1);
            }
        },
        None => Box::new(std::io::stdout()),
    };
    let mut buf = vec![Complex32::new(0.0, 0.0); 65536.min(total)];
    let mut written = 0usize;
    let mut bytes = Vec::with_capacity(buf.len() * 4);
    while written < total {
        let n = buf.len().min(total - written);
        if src.read(&mut buf[..n]).unwrap_or(0) == 0 {
            break;
        }
        bytes.clear();
        for z in &buf[..n] {
            if s16 {
                bytes.extend_from_slice(&f32_to_i16_sat(z.re * 32767.0).to_le_bytes());
                if !real {
                    bytes.extend_from_slice(&f32_to_i16_sat(z.im * 32767.0).to_le_bytes());
                }
            } else {
                bytes.extend_from_slice(&z.re.to_le_bytes());
                if !real {
                    bytes.extend_from_slice(&z.im.to_le_bytes());
                }
            }
        }
        if out.write_all(&bytes).is_err() {
            break;
        }
        written += n;
    }
    let _ = out.flush();
}
