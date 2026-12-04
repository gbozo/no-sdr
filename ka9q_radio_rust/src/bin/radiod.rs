//! `radiod` — multichannel SDR daemon.

use std::path::PathBuf;
use std::process::exit;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ka9q_radio::radiod::{validate_config, Radiod, RadiodConfig};

fn usage() {
    eprintln!(
        "ka9q-radio radiod {}\n\
         usage: radiod [-v] [-N name] [-b bus] [-d dev] [-s serial] config.conf\n\
         \n\
           -v            increase verbosity (repeatable)\n\
           -V, --version show version and exit\n\
           -N name       instance name (for logs/status)\n\
           -b bus        USB bus number (for USB drivers)\n\
           -d dev        USB device number\n\
           -s serial     USB serial number\n\
           --validate    check the configuration and exit\n\
           --list        list the configured channels and exit\n\
           --demo        force the synthetic front end\n",
        ka9q_radio::VERSION
    );
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let mut config: Option<PathBuf> = None;
    let mut name = None;
    let mut verbose = 0u8;
    let mut validate = false;
    let mut list = false;
    let mut demo = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                usage();
                exit(0);
            }
            "-V" | "--version" => {
                println!(
                    "radiod {} (ka9q-radio Rust port, {} {})",
                    ka9q_radio::VERSION,
                    std::env::consts::OS,
                    std::env::consts::ARCH
                );
                exit(0);
            }
            "-v" => verbose += 1,
            "--demo" => demo = true,
            "--validate" => validate = true,
            "--list" => list = true,
            "-N" => name = args.next(),
            "-b" | "-d" | "-s" => {
                let _ = args.next();
            }
            _ if a.starts_with("-b") && a.len() > 2 => {}
            _ if a.starts_with("-d") && a.len() > 2 => {}
            _ if a.starts_with("-s") && a.len() > 2 => {}
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                usage();
                exit(2);
            }
            _ => {
                if config.is_some() {
                    eprintln!("only one config file may be given");
                    exit(2);
                }
                config = Some(PathBuf::from(a));
            }
        }
    }
    let Some(path) = config else {
        eprintln!("config file missing");
        usage();
        exit(2);
    };
    if validate {
        match validate_config(&path) {
            Ok(0) => {
                println!("{}: configuration OK", path.display());
                exit(0);
            }
            Ok(n) => {
                eprintln!("{}: {n} unknown keys", path.display());
                exit(1);
            }
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                exit(1);
            }
        }
    }
    let mut rc = RadiodConfig::new(path);
    rc.name = name;
    rc.verbose = verbose;
    rc.demo = demo || rc.demo;
    let mut radiod = match Radiod::new(rc) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("radiod: {e}");
            exit(1);
        }
    };
    if list {
        for (ssrc, name, freq, demod) in radiod.list_channels() {
            println!(
                "{ssrc:08x} {:<24} {:>12.6} MHz {}",
                name,
                freq / 1e6,
                demod.name()
            );
        }
        exit(0);
    }
    // Graceful shutdown on SIGINT/SIGTERM.  Use a plain signal handler so it
    // does not depend on a runtime's signal plumbing.
    static STOP: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn on_signal(_sig: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }
    let running = radiod.running_flag();
    unsafe {
        libc::signal(libc::SIGINT, on_signal as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as libc::sighandler_t);
        libc::signal(libc::SIGQUIT, on_signal as libc::sighandler_t);
    }
    {
        let running = running.clone();
        std::thread::spawn(move || {
            while !STOP.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            eprintln!("radiod: shutdown requested");
            running.store(false, Ordering::Relaxed);
        });
    }
    eprintln!(
        "radiod {}: {} channels, {} Hz, {}",
        ka9q_radio::VERSION,
        radiod.list_channels().len(),
        radiod.frontend_status().samprate,
        if radiod.frontend_status().isreal {
            "real"
        } else {
            "complex"
        }
    );
    if let Err(e) = radiod.run() {
        eprintln!("radiod: {e}");
        exit(1);
    }
}
