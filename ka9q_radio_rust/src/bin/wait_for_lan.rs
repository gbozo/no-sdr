//! `wait-for-lan` — wait until a network interface is up and multicast works.
//!
//! systemd starts radiod before the LAN is necessarily ready; this small
//! helper blocks until the configured interface exists and a multicast group
//! can be joined.

use std::ffi::CString;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::exit;
use std::time::{Duration, Instant};

fn usage() {
    eprintln!(
        "wait-for-lan {}\n\
         usage: wait-for-lan [--iface IFACE] [--group ADDR] [--timeout SEC]\n",
        ka9q_radio::VERSION
    );
}

fn iface_up(name: &str) -> bool {
    let Ok(c) = CString::new(name) else {
        return false;
    };
    unsafe {
        let idx = libc::if_nametoindex(c.as_ptr());
        if idx == 0 {
            return false;
        }
        // Check IFF_UP via getifaddrs.
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return false;
        }
        let mut up = false;
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let n = std::ffi::CStr::from_ptr(ifa.ifa_name);
                if n.to_bytes() == name.as_bytes() && ifa.ifa_flags & libc::IFF_UP as u32 != 0 {
                    up = true;
                    break;
                }
            }
            cur = (*cur).ifa_next;
        }
        libc::freeifaddrs(ifap);
        up
    }
}

fn main() {
    let mut iface = "eth0".to_string();
    let mut group: SocketAddr = "239.0.0.1:5004".parse().unwrap();
    let mut timeout = 60.0f64;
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
            "-i" | "--iface" => iface = need(),
            "-g" | "--group" => {
                group = ka9q_radio::multicast::parse_dest(&need(), 5004).unwrap_or(group)
            }
            "-t" | "--timeout" => timeout = need().parse().unwrap_or(timeout),
            _ => {}
        }
    }
    let start = Instant::now();
    loop {
        let up = iface == "any" || iface_up(&iface);
        if up {
            // Try a join.  A failure usually means the address is not
            // multicast-capable yet.
            let local = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), group.port());
            if ka9q_radio::multicast::UdpReceiver::bind(local, Some(group), Some(&iface)).is_ok() {
                println!("{} ready", iface);
                return;
            }
        }
        if start.elapsed().as_secs_f64() >= timeout {
            eprintln!("wait-for-lan: timed out waiting for {iface}");
            exit(1);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
