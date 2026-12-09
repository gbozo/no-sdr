//! Client-side control API for radiod, plus the status decoder used by
//! `control`, `monitor`, `pcmrecord`, etc.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::config::Dictionary;
use crate::modes::{make_maddr, ChannelConfig};
use crate::multicast::{parse_dest, set_multicast_interface, UdpReceiver};
use crate::rtp::Encoding;
use crate::status::{
    decode_status, ChannelStatus, DemodType, Encoder, FrontendStatus, PacketType, StatusType,
};
use crate::{Result, DEFAULT_MCAST_PORT, PKTSIZE};

/// A client session connected to one radiod status group.
pub struct ControlClient {
    cmd: UdpSocket,
    listen: UdpReceiver,
    group: SocketAddr,
    pub frontend: FrontendStatus,
    pub channels: HashMap<u32, ChannelStatus>,
    pub verbose: u8,
}

impl ControlClient {
    /// Connect to the status group named by `status` (a literal multicast
    /// address or a site name hashed to a multicast group, as radiod does).
    pub fn connect(status: &str, iface: Option<&str>) -> Result<Self> {
        let group = match parse_dest(status, DEFAULT_MCAST_PORT) {
            Ok(g) => g,
            Err(_) => {
                let ip = Ipv4Addr::from(make_maddr(status));
                SocketAddr::new(ip.into(), DEFAULT_MCAST_PORT)
            }
        };
        let bind = match group {
            SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
        };
        let cmd = UdpSocket::bind(bind)?;
        cmd.set_read_timeout(Some(Duration::from_millis(500)))?;
        let _ = cmd.set_multicast_loop_v4(true);
        let local = SocketAddr::new(
            match group {
                SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            },
            group.port(),
        );
        let listen = UdpReceiver::bind(local, group.ip().is_multicast().then_some(group), iface)?;
        listen.set_read_timeout(Some(Duration::from_millis(250)))?;
        let _ = set_multicast_interface(&cmd, group, iface);
        Ok(Self {
            cmd,
            listen,
            group,
            frontend: FrontendStatus::default(),
            channels: HashMap::new(),
            verbose: 0,
        })
    }

    pub fn group(&self) -> SocketAddr {
        self.group
    }

    fn send_encoder(&self, enc: Encoder, dest: Option<SocketAddr>) -> Result<()> {
        let dest = dest.unwrap_or(self.group);
        self.cmd.send_to(&enc.finish(), dest)?;
        Ok(())
    }

    pub fn send_raw(&self, ssrc: u32, tag: u64, build: impl FnOnce(&mut Encoder)) -> Result<()> {
        let mut e = Encoder::with_capacity(256);
        e.buf.push(PacketType::Command as u8);
        e.int32(StatusType::OUTPUT_SSRC, ssrc);
        if tag != 0 {
            e.int64(StatusType::COMMAND_TAG, tag);
        }
        build(&mut e);
        e.eol();
        self.send_encoder(e, None)
    }

    pub fn poll_frontend(&self) -> Result<()> {
        self.send_raw(0, 0, |_| {})
    }

    pub fn poll_all(&self, tag: u64) -> Result<()> {
        self.send_raw(0xffff_ffff, tag, |_| {})
    }

    pub fn poll(&self, ssrc: u32, tag: u64) -> Result<()> {
        self.send_raw(ssrc, tag, |_| {})
    }

    pub fn tune(&self, ssrc: u32, hz: f64) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.double(StatusType::RADIO_FREQUENCY, hz);
        })
    }

    pub fn set_shift(&self, ssrc: u32, hz: f64) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.double(StatusType::SHIFT_FREQUENCY, hz);
        })
    }

    pub fn set_samprate(&self, ssrc: u32, rate: u32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int32(StatusType::OUTPUT_SAMPRATE, rate);
        })
    }

    pub fn set_demod(&self, ssrc: u32, demod: DemodType) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::DEMOD_TYPE, demod as i32 as i64);
        })
    }

    pub fn set_filter(&self, ssrc: u32, low: f32, high: f32, beta: Option<f32>) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::LOW_EDGE, low);
            e.float(StatusType::HIGH_EDGE, high);
            if let Some(b) = beta {
                e.float(StatusType::KAISER_BETA, b);
            }
        })
    }

    pub fn set_squelch(&self, ssrc: u32, open_db: f32, close_db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::SQUELCH_OPEN, open_db);
            e.float(StatusType::SQUELCH_CLOSE, close_db);
        })
    }

    pub fn set_snr_squelch(&self, ssrc: u32, on: bool) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.boolean(StatusType::SNR_SQUELCH, on);
        })
    }

    pub fn set_pll(&self, ssrc: u32, on: bool, square: bool) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.boolean(StatusType::PLL_ENABLE, on || square);
            e.boolean(StatusType::PLL_SQUARE, square);
        })
    }

    pub fn set_agc(&self, ssrc: u32, on: bool) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.boolean(StatusType::AGC_ENABLE, on);
        })
    }

    pub fn set_gain(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::GAIN, db);
        })
    }

    /// Front-end RF gain / attenuation (`RF_GAIN` / `RF_ATTEN`).
    pub fn set_rf_gain(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::RF_GAIN, db);
        })
    }

    pub fn set_rf_attenuation(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::RF_ATTEN, db.abs());
        })
    }

    pub fn set_headroom(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::HEADROOM, db);
        })
    }

    pub fn set_encoding(&self, ssrc: u32, enc: Encoding) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::OUTPUT_ENCODING, enc as i32 as i64);
        })
    }

    pub fn set_channels(&self, ssrc: u32, channels: u8) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::OUTPUT_CHANNELS, channels as i64);
        })
    }

    pub fn set_ttl(&self, ssrc: u32, ttl: u8) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::OUTPUT_TTL, ttl as i64);
        })
    }

    pub fn set_preset(&self, ssrc: u32, preset: &str) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.string(StatusType::PRESET, preset);
        })
    }

    pub fn set_lifetime(&self, ssrc: u32, blocks: i64) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::LIFETIME, blocks);
        })
    }

    pub fn set_dest(&self, ssrc: u32, dest: SocketAddr) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.socket(StatusType::OUTPUT_DATA_DEST_SOCKET, &dest);
        })
    }

    /// Receive one status packet from either the reply socket or the status
    /// multicast group, updating `frontend` and `channels`.
    pub fn recv(&mut self) -> Option<StatusEvent> {
        let mut buf = [0u8; PKTSIZE];
        for _ in 0..4 {
            let got = self.cmd.recv_from(&mut buf).ok();
            let got = match got {
                Some(v) => v,
                None => match self.listen.recv(&mut buf) {
                    Ok(v) => v,
                    Err(_) => return None,
                },
            };
            let (n, src) = got;
            if n < 2 || buf[0] != PacketType::Status as u8 {
                continue;
            }
            let mut ch = ChannelStatus::default();
            if decode_status(&buf[..n], &mut self.frontend, &mut ch).is_ok() {
                if ch.ssrc != 0 {
                    self.channels.insert(ch.ssrc, ch.clone());
                }
                return Some(StatusEvent {
                    source: src,
                    ssrc: ch.ssrc,
                    frontend: self.frontend.clone(),
                    channel: if ch.ssrc != 0 { Some(ch) } else { None },
                });
            }
        }
        None
    }

    /// Wait up to `timeout` for status events.
    pub fn wait(&mut self, timeout: Duration) -> Vec<StatusEvent> {
        let end = Instant::now() + timeout;
        let mut events = Vec::new();
        while Instant::now() < end {
            if let Some(e) = self.recv() {
                events.push(e);
            } else {
                break;
            }
        }
        events
    }
}

#[derive(Debug, Clone)]
pub struct StatusEvent {
    pub source: SocketAddr,
    pub ssrc: u32,
    pub frontend: FrontendStatus,
    pub channel: Option<ChannelStatus>,
}

/// Resolve the status/data name from a config file.
pub fn status_name_from_config(path: &std::path::Path) -> Result<String> {
    let d = Dictionary::load(path)?;
    Ok(d.get_string("global", "status", "radiod.local").to_string())
}

/// Resolve a channel data group from a config section.
pub fn data_group_from_config(path: &std::path::Path, section: &str) -> Result<Option<SocketAddr>> {
    let d = Dictionary::load(path)?;
    let Some(v) = d.get(section, "data") else {
        return Ok(None);
    };
    Ok(parse_dest(v, crate::DEFAULT_RTP_PORT).ok())
}

/// Build a status/data name from channel config (used by tools).
pub fn channel_data_name(cfg: &ChannelConfig) -> String {
    cfg.data
        .clone()
        .unwrap_or_else(|| format!("{}.local", cfg.name.replace(' ', "-")))
}

/// Parse a frequency argument (`14.074m`, `14m074`, or plain Hz).
pub fn parse_frequency_arg(s: &str) -> Option<f64> {
    crate::config::parse_number(s)
}
