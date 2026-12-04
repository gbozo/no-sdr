//! `rtl_tcp` client source, compatible with rtl_tcp and other servers that
//! speak the same 12-byte header protocol.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use num_complex::Complex32;

use super::Source;
use crate::{Error, Result};

const CMD_SET_FREQ: u8 = 0x01;
const CMD_SET_SAMPLE_RATE: u8 = 0x02;
const CMD_SET_GAIN_MODE: u8 = 0x03;
const CMD_SET_GAIN: u8 = 0x04;
const CMD_SET_FREQ_CORRECTION: u8 = 0x05;
const CMD_SET_BIAS_TEE: u8 = 0x0e;

pub struct RtlTcpSource {
    stream: TcpStream,
    samprate: f64,
    frequency: f64,
    buf: Vec<u8>,
    pos: usize,
    seq: u32,
    samples: u64,
    header: [u8; 12],
}

impl RtlTcpSource {
    pub fn connect(addr: SocketAddr, samprate: f64, frequency: f64) -> Result<Self> {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        // Read the 12-byte dongle info header.
        let mut info = [0u8; 12];
        stream.read_exact(&mut info)?;
        if &info[0..4] != b"RTL0" {
            return Err(Error::frontend("bad rtl_tcp magic"));
        }
        let mut s = Self {
            stream,
            samprate,
            frequency,
            buf: Vec::new(),
            pos: 0,
            seq: 0,
            samples: 0,
            header: [0; 12],
        };
        s.command(CMD_SET_SAMPLE_RATE, samprate as u32);
        s.command(CMD_SET_FREQ, frequency as u32);
        Ok(s)
    }

    fn command(&mut self, cmd: u8, param: u32) {
        let mut b = [0u8; 5];
        b[0] = cmd;
        b[1..].copy_from_slice(&param.to_be_bytes());
        let _ = self.stream.write_all(&b);
    }

    fn fill(&mut self) -> Result<()> {
        self.stream.read_exact(&mut self.header)?;
        if &self.header[0..4] != b"RTL0" {
            return Err(Error::frontend("rtl_tcp stream lost sync"));
        }
        self.seq = u32::from_be_bytes([
            self.header[4],
            self.header[5],
            self.header[6],
            self.header[7],
        ]);
        let len = u32::from_be_bytes([
            self.header[8],
            self.header[9],
            self.header[10],
            self.header[11],
        ]) as usize;
        if len > 16 * 1024 * 1024 {
            return Err(Error::frontend("rtl_tcp packet too large"));
        }
        self.buf.resize(len, 0);
        self.stream.read_exact(&mut self.buf)?;
        self.pos = 0;
        Ok(())
    }
}

impl Source for RtlTcpSource {
    fn sample_rate(&self) -> f64 {
        self.samprate
    }
    fn frequency(&self) -> f64 {
        self.frequency
    }
    fn is_real(&self) -> bool {
        false
    }
    fn bits_per_sample(&self) -> u32 {
        8
    }
    fn description(&self) -> String {
        format!(
            "rtl_tcp:{}",
            self.stream
                .peer_addr()
                .map(|a| a.to_string())
                .unwrap_or_default()
        )
    }
    fn read(&mut self, out: &mut [Complex32]) -> Result<usize> {
        let need = out.len() * 2;
        if self.buf.len() - self.pos < need {
            self.fill()?;
        }
        let n = (out.len()).min((self.buf.len() - self.pos) / 2);
        for (i, s) in out.iter_mut().take(n).enumerate() {
            let i0 = self.buf[self.pos + i * 2];
            let q0 = self.buf[self.pos + i * 2 + 1];
            *s = Complex32::new((i0 as f32 - 127.5) / 128.0, (q0 as f32 - 127.5) / 128.0);
        }
        self.pos += n * 2;
        self.samples += n as u64;
        Ok(n)
    }
    fn tune(&mut self, hz: f64) -> Result<f64> {
        self.frequency = hz;
        self.command(CMD_SET_FREQ, hz as u32);
        Ok(hz)
    }
    fn set_gain(&mut self, db: f32) -> Result<f32> {
        // rtl_tcp gain is in tenths of a dB.
        self.command(CMD_SET_GAIN_MODE, 1); // manual
        self.command(CMD_SET_GAIN, (db * 10.0) as u32);
        Ok(db)
    }
    fn set_bias_tee(&mut self, on: bool) -> Result<()> {
        self.command(CMD_SET_BIAS_TEE, on as u32);
        Ok(())
    }
    fn samples(&self) -> u64 {
        self.samples
    }
    fn shutdown(&mut self) -> Result<()> {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        Ok(())
    }
}
