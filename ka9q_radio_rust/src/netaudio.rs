//! Receiving and decoding RTP audio streams (shared by `monitor`,
//! `pcmrecord`, `pcmcat`, `powers`, ...).

use std::net::SocketAddr;
use std::time::Duration;

use crate::audio::{decode_pcm, OpusDecoder};
use crate::multicast::UdpReceiver;
use crate::rtp::{Encoding, PayloadMap, RtpHeader, RtpReceiver};
use crate::{Error, Result, PKTSIZE};

#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub ssrc: u32,
    pub payload_type: u8,
    pub sequence: u16,
    pub timestamp: u32,
    pub marker: bool,
    pub rate: u32,
    pub channels: u8,
    pub samples: Vec<f32>,
    pub payload_len: usize,
}

/// A receiver for one RTP audio stream.
pub struct AudioStream {
    recv: UdpReceiver,
    pub map: PayloadMap,
    pub rtp: RtpReceiver,
    decoder: Option<OpusDecoder>,
    decoder_key: (u8, u32),
    pub rate: u32,
    pub channels: u8,
    pub encoding: Encoding,
    pub ssrc: u32,
    pub packets: u64,
    pub bytes: u64,
    pub drops: u64,
    pub last_error: Option<String>,
}

impl AudioStream {
    pub fn join(dest: SocketAddr, iface: Option<&str>, rate: u32, channels: u8) -> Result<Self> {
        let recv = UdpReceiver::join(dest, iface)?;
        recv.set_read_timeout(Some(Duration::from_millis(250)))?;
        Ok(Self {
            recv,
            map: PayloadMap::new(),
            rtp: RtpReceiver::new(),
            decoder: None,
            decoder_key: (0, 0),
            rate,
            channels,
            encoding: Encoding::S16Be,
            ssrc: 0,
            packets: 0,
            bytes: 0,
            drops: 0,
            last_error: None,
        })
    }

    pub fn bind(local: SocketAddr, iface: Option<&str>, rate: u32, channels: u8) -> Result<Self> {
        let recv = UdpReceiver::bind(local, None, iface)?;
        recv.set_read_timeout(Some(Duration::from_millis(250)))?;
        Ok(Self {
            recv,
            map: PayloadMap::new(),
            rtp: RtpReceiver::new(),
            decoder: None,
            decoder_key: (0, 0),
            rate,
            channels,
            encoding: Encoding::S16Be,
            ssrc: 0,
            packets: 0,
            bytes: 0,
            drops: 0,
            last_error: None,
        })
    }

    pub fn socket(&self) -> &UdpReceiver {
        &self.recv
    }

    /// Update the payload mapping from a status beacon.
    pub fn set_payload(&mut self, pt: u8, rate: u32, channels: u8, encoding: Encoding) {
        self.map.set(
            pt,
            crate::rtp::PayloadInfo {
                samprate: rate,
                channels,
                encoding,
            },
        );
    }

    /// Receive one RTP packet and decode it.  Returns `None` on timeout.
    pub fn recv(&mut self) -> Result<Option<AudioPacket>> {
        let mut buf = [0u8; PKTSIZE];
        let (n, _src) = match self.recv.recv(&mut buf) {
            Ok(v) => v,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Ok(None)
            }
            Err(e) => return Err(Error::Io(e)),
        };
        let Some((h, off)) = RtpHeader::parse(&buf[..n]) else {
            return Ok(None);
        };
        if h.version != 2 {
            return Ok(None);
        }
        let payload = &buf[off..n];
        self.packets += 1;
        self.bytes += payload.len() as u64;
        self.rtp.process(&h, payload.len());
        // `rtp.drops` is cumulative, not a per-packet delta.
        self.drops = self.rtp.drops;
        self.ssrc = h.ssrc;
        let info = self.map.get(h.payload_type);
        let mut rate = if info.samprate > 0 {
            info.samprate
        } else {
            self.rate
        };
        let mut channels = if info.channels > 0 {
            info.channels
        } else {
            self.channels
        };
        let mut encoding = info.encoding;
        if encoding == Encoding::NoEncoding {
            encoding = self.encoding;
        }
        if encoding == Encoding::Opus || encoding == Encoding::OpusVoip {
            rate = 48_000;
            channels = 2;
        }
        self.rate = rate;
        self.channels = channels;
        self.encoding = encoding;
        let mut samples = Vec::new();
        match encoding {
            Encoding::Opus | Encoding::OpusVoip => {
                if self.decoder_key != (h.payload_type, rate) {
                    match OpusDecoder::new(rate, channels) {
                        Ok(d) => {
                            self.decoder = Some(d);
                            self.decoder_key = (h.payload_type, rate);
                        }
                        Err(e) => {
                            self.last_error = Some(e.to_string());
                            return Ok(None);
                        }
                    }
                }
                if let Some(dec) = &mut self.decoder {
                    // Opus can carry a mono stream in a stereo decoder; the
                    // returned channel count is authoritative.
                    if let Err(e) = dec.decode(payload, &mut samples, false) {
                        self.last_error = Some(e.to_string());
                        return Ok(None);
                    }
                    if dec.channels == 2 && samples.len() % 2 == 0 {
                        channels = 2;
                    }
                }
            }
            _ => decode_pcm(payload, encoding, &mut samples),
        }
        Ok(Some(AudioPacket {
            ssrc: h.ssrc,
            payload_type: h.payload_type,
            sequence: h.seq,
            timestamp: h.timestamp,
            marker: h.marker,
            rate,
            channels,
            samples,
            payload_len: payload.len(),
        }))
    }

    /// Blocking receive with a deadline.
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<AudioPacket>> {
        let end = std::time::Instant::now() + timeout;
        loop {
            match self.recv()? {
                Some(p) => return Ok(Some(p)),
                None => {
                    if std::time::Instant::now() >= end {
                        return Ok(None);
                    }
                }
            }
        }
    }
}

/// Resolve an RTP destination with an optional status group.
pub fn destinations(spec: &str, default_port: u16) -> Result<Vec<SocketAddr>> {
    let mut out = Vec::new();
    out.push(crate::multicast::parse_dest(spec, default_port)?);
    Ok(out)
}
