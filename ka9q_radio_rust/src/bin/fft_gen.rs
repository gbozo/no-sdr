//! `fft-gen` — plan and benchmark FFT sizes used by radiod.
//!
//! The C program writes FFTW wisdom.  rustfft plans at run time, but this
//! utility still measures the lengths implied by a configuration or an
//! explicit list and writes a list of known-good sizes to `fft.log`.

use std::fs::OpenOptions;
use std::io::Write;
use std::process::exit;
use std::time::Instant;

use ka9q_radio::config::Dictionary;
use ka9q_radio::dsp::fft::FftPlan;
use ka9q_radio::modes::round_samprate;
use num_complex::Complex32;

fn usage() {
    eprintln!(
        "fft-gen {}\n\
         usage: fft-gen [--config FILE] [--sizes N,N,...] [--log FILE] [--repeat N]\n\
         \n\
         With --config, derives filter FFT sizes for the front-end sample rate\n\
         and every channel section.\n",
        ka9q_radio::VERSION
    );
}

fn bench(n: usize, repeat: usize) -> f64 {
    let plan = FftPlan::new(n);
    let mut buf: Vec<Complex32> = (0..n)
        .map(|i| {
            let a = i as f32 * 0.001;
            Complex32::new(a.cos(), a.sin())
        })
        .collect();
    // Warm up.
    plan.forward(&mut buf);
    plan.inverse(&mut buf);
    let t = Instant::now();
    for _ in 0..repeat {
        plan.forward(&mut buf);
        plan.inverse(&mut buf);
    }
    t.elapsed().as_secs_f64() / repeat as f64
}

fn main() {
    let mut sizes: Vec<usize> = Vec::new();
    let mut log = Some("fft.log".to_string());
    let mut repeat = 5usize;
    let mut config = None;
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
                println!("fft-gen {}", ka9q_radio::VERSION);
                exit(0);
            }
            "--sizes" => {
                for s in need().split(',') {
                    if let Ok(n) = s.trim().parse::<usize>() {
                        sizes.push(n);
                    }
                }
            }
            "--log" => log = Some(need()),
            "--repeat" => repeat = need().parse().unwrap_or(5).max(1),
            "--config" => config = Some(std::path::PathBuf::from(need())),
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => config = Some(std::path::PathBuf::from(a)),
        }
    }
    let mut blocktime = 0.02;
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            blocktime = d
                .get("global", "blocktime")
                .and_then(ka9q_radio::config::parse_number)
                .unwrap_or(blocktime);
            let fs = d
                .get("global", "samprate")
                .and_then(ka9q_radio::config::parse_number)
                .or_else(|| {
                    let hw = d.get_string("global", "hardware", "");
                    d.get(hw, "samprate")
                        .and_then(ka9q_radio::config::parse_number)
                })
                .unwrap_or(2_400_000.0);
            let overlap = d
                .get("global", "overlap")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(5)
                .clamp(2, 16);
            let l = ((fs * blocktime).round() as usize).max(64);
            // Exact C geometry: M = L/(overlap-1)+1, N = L+M-1.
            let target = l + (l / (overlap - 1)).max(8);
            sizes.push(target);
            for sec in d.section_names() {
                if sec.eq_ignore_ascii_case("global") {
                    continue;
                }
                let sr = d
                    .get(sec, "samprate")
                    .and_then(ka9q_radio::config::parse_number)
                    .map(|x| round_samprate(x as u32, blocktime, overlap))
                    .unwrap_or(12_000);
                let out_len = (sr as f64 * blocktime).round() as usize;
                let out_points = (out_len * target) / l;
                if out_points > 32 {
                    sizes.push(out_points);
                }
            }
        }
    }
    if sizes.is_empty() {
        for n in [
            1024, 2048, 4096, 8192, 12000, 16384, 32768, 60000, 65536, 131072,
        ] {
            sizes.push(n);
        }
    }
    sizes.sort_unstable();
    sizes.dedup();
    let mut logfile = log
        .as_ref()
        .and_then(|p| OpenOptions::new().create(true).append(true).open(p).ok());
    println!("{:<10} {:>12} {:>12}", "size", "time_us", "MB/s");
    for n in sizes {
        let t = bench(n, repeat);
        let bytes = n as f64 * std::mem::size_of::<Complex32>() as f64 * 2.0;
        println!("{:<10} {:>12.1} {:>12.1}", n, t * 1e6, bytes / t / 1e6);
        if let Some(f) = &mut logfile {
            let _ = writeln!(f, "cf{n}");
        }
    }
}
