//! `tune` — one-shot frequency change for a radiod channel.

use std::path::PathBuf;
use std::process::exit;
use std::time::Duration;

use ka9q_radio::config::Dictionary;
use ka9q_radio::control::{parse_ssrc, section_data_group, select_channel, ControlClient};

fn main() {
    let mut status = None;
    let mut section = None;
    let mut ssrc = None;
    let mut iface = None;
    let mut freq = None;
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
                println!(
                    "usage: tune [-s STATUS] [-c SECTION] [--ssrc HEX] FREQ [config.conf]"
                );
                exit(0);
            }
            "-s" | "--status" => status = Some(need()),
            "-c" | "--channel" => section = Some(need()),
            "--ssrc" => {
                let v = need();
                match parse_ssrc(&v) {
                    Some(s) => ssrc = Some(s),
                    None => {
                        eprintln!("tune: invalid SSRC {v} (hex needs a 0x prefix)");
                        exit(2);
                    }
                }
            }
            "--iface" => iface = Some(need()),
            _ if a.starts_with('-') => {
                eprintln!("unknown option {a}");
                exit(2);
            }
            _ => {
                if freq.is_none() {
                    freq = ka9q_radio::config::parse_number(&a);
                } else {
                    config = Some(PathBuf::from(a));
                }
            }
        }
    }
    let Some(freq) = freq else {
        eprintln!("tune: frequency missing");
        exit(2);
    };
    let mut section_data = None;
    if let Some(path) = &config {
        if let Ok(d) = Dictionary::load(path) {
            if status.is_none() {
                status = Some(d.get_string("global", "status", "radiod.local").to_string());
            }
            if let Some(sec) = &section {
                section_data = section_data_group(&d, sec);
            }
        }
    }
    let spec = status.unwrap_or_else(|| "radiod.local".into());
    let mut client = ControlClient::connect(&spec, iface.as_deref()).unwrap_or_else(|e| {
        eprintln!("tune: {e}");
        exit(1)
    });
    if ssrc.is_none() {
        client.poll_all(0).unwrap_or_else(|e| {
            eprintln!("tune: {e}");
            exit(1)
        });
        let _ = client.wait(Duration::from_millis(800));
        // Deterministic: exact preset, then the config section's data group,
        // then a unique substring.  No silent "first channel in the map".
        ssrc = Some(
            select_channel(&client.channels, section.as_deref(), section_data).unwrap_or_else(
                |e| {
                    eprintln!("tune: {e}");
                    exit(1)
                },
            ),
        );
    }
    let Some(ssrc) = ssrc else {
        eprintln!("tune: no channel found; use --ssrc");
        exit(1);
    };
    if let Err(e) = client.tune(ssrc, freq) {
        eprintln!("tune: {e}");
        exit(1);
    }
    let _ = client.poll(ssrc, 0);
    let _ = client.wait(Duration::from_millis(700));
    if let Some(c) = client.channels.get(&ssrc) {
        println!("{:08x} tuned to {:.6} MHz", ssrc, c.tune_freq / 1e6);
    } else {
        println!("{:08x} tuned to {:.6} MHz", ssrc, freq / 1e6);
    }
}
