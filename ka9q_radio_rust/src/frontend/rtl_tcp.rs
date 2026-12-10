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
/// RTL2832 digital AGC, separate from the tuner AGC in `CMD_SET_GAIN_MODE`.
const CMD_SET_AGC_MODE: u8 = 0x08;
const CMD_SET_DIRECT_SAMPLING: u8 = 0x09;
const CMD_SET_OFFSET_TUNING: u8 = 0x0a;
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
    calibrate: f64,
    ppm: i32,
    agc: bool,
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
            calibrate: 0.0,
            ppm: 0,
            agc: false,
        };
        s.command(CMD_SET_SAMPLE_RATE, samprate as u32);
        s.command(CMD_SET_FREQ, frequency as u32);
        // rtlsdr.c keeps the RTL2832 digital AGC off; tuner AGC is the
        // separate gain-mode command.
        s.command(CMD_SET_AGC_MODE, 0);
        Ok(s)
    }

    /// Current crystal correction in ppm (`CMD_SET_FREQ_CORRECTION`).
    pub fn ppm(&self) -> i32 {
        self.ppm
    }

    /// Send one 5-byte rtl_tcp command: opcode plus a big-endian 32-bit
    /// payload.  Signed values are sent as their two's-complement bit pattern,
    /// which is what rtl_tcp servers expect for ppm correction.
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
        let mut payload = vec![0u8; len];
        self.stream.read_exact(&mut payload)?;
        // Keep any unread bytes from the previous packet; packet boundaries
        // are irrelevant because rtl_tcp is a continuous IQ stream.
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        self.buf.extend_from_slice(&payload);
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
        while self.buf.len() - self.pos < need {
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
    fn set_calibration(&mut self, cal: f64) -> Result<()> {
        self.calibrate = cal;
        let hz = self.frequency;
        self.tune(hz)?;
        Ok(())
    }
    fn set_ppm(&mut self, ppm: i32) -> Result<()> {
        self.ppm = ppm;
        self.command(CMD_SET_FREQ_CORRECTION, ppm as u32);
        Ok(())
    }
    fn tune(&mut self, hz: f64) -> Result<f64> {
        self.frequency = hz;
        let device_hz = hz / (1.0 + self.calibrate);
        self.command(CMD_SET_FREQ, device_hz as u32);
        Ok(hz)
    }
    fn set_agc(&mut self, on: bool) -> Result<()> {
        // 0 = tuner AGC, 1 = manual gain.
        self.command(CMD_SET_GAIN_MODE, if on { 0 } else { 1 });
        self.agc = on;
        Ok(())
    }
    fn set_direct_sampling(&mut self, mode: i32) -> Result<()> {
        self.command(CMD_SET_DIRECT_SAMPLING, mode.max(0) as u32);
        Ok(())
    }
    fn set_offset_tuning(&mut self, on: bool) -> Result<()> {
        self.command(CMD_SET_OFFSET_TUNING, on as u32);
        Ok(())
    }
    fn set_gain(&mut self, db: f32) -> Result<f32> {
        // rtl_tcp gain is in tenths of a dB; a manual gain setting also takes
        // the tuner out of AGC.
        let db = if db.is_finite() { db.max(0.0) } else { 0.0 };
        let tenths = (db * 10.0).round() as u32;
        self.command(CMD_SET_GAIN_MODE, 1);
        self.command(CMD_SET_GAIN, tenths);
        self.agc = false;
        Ok(tenths as f32 / 10.0)
    }
    fn set_bias_tee(&mut self, on: bool) -> Result<()> {
        self.command(CMD_SET_BIAS_TEE, on as u32);
        Ok(())
    }
    fn agc_enabled(&self) -> bool {
        self.agc
    }
    fn samples(&self) -> u64 {
        self.samples
    }
    fn shutdown(&mut self) -> Result<()> {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn keeps_partial_packet_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut info = [0u8; 12];
            info[..4].copy_from_slice(b"RTL0");
            s.write_all(&info).unwrap();
            // Consume the setup commands (sample rate, frequency, digital AGC)
            // so closing the socket does not reset the client's receive path.
            let mut cmd = [0u8; 5];
            for _ in 0..3 {
                s.read_exact(&mut cmd).unwrap();
            }
            for (seq, first) in [(1u32, 0u8), (2u32, 100u8)] {
                let mut h = [0u8; 12];
                h[..4].copy_from_slice(b"RTL0");
                h[4..8].copy_from_slice(&seq.to_be_bytes());
                h[8..12].copy_from_slice(&16u32.to_be_bytes());
                s.write_all(&h).unwrap();
                let mut payload = [0u8; 16];
                for i in 0..8 {
                    payload[i * 2] = first + i as u8;
                    payload[i * 2 + 1] = first + i as u8;
                }
                s.write_all(&payload).unwrap();
            }
        });
        let mut src = RtlTcpSource::connect(addr, 2_400_000.0, 100_000_000.0).unwrap();
        let mut a = [Complex32::new(0.0, 0.0); 4];
        assert_eq!(src.read(&mut a).unwrap(), 4);
        assert!((a[0].re - (0.0 - 127.5) / 128.0).abs() < 1e-6);
        let mut b = [Complex32::new(0.0, 0.0); 6];
        assert_eq!(src.read(&mut b).unwrap(), 6);
        // 4 samples left over from packet 1, then 2 from packet 2.
        assert!((b[0].re - (4.0 - 127.5) / 128.0).abs() < 1e-6);
        assert!((b[4].re - (100.0 - 127.5) / 128.0).abs() < 1e-6);
        server.join().unwrap();
    }

    fn read_command(s: &mut TcpStream) -> (u8, u32) {
        let mut cmd = [0u8; 5];
        s.read_exact(&mut cmd).unwrap();
        (cmd[0], u32::from_be_bytes([cmd[1], cmd[2], cmd[3], cmd[4]]))
    }

    #[test]
    fn control_commands_cover_ppm_and_the_rtl_switches() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut info = [0u8; 12];
            info[..4].copy_from_slice(b"RTL0");
            s.write_all(&info).unwrap();
            let mut got = Vec::new();
            // Sample rate, frequency and digital-AGC-off sent by connect(),
            // then every control command the test issues.
            for _ in 0..10 {
                got.push(read_command(&mut s));
            }
            got
        });
        let mut src = RtlTcpSource::connect(addr, 1_024_000.0, 14_074_000.0).unwrap();
        // Negative ppm must survive as a two's-complement payload.
        src.set_ppm(-3).unwrap();
        assert_eq!(src.ppm(), -3);
        assert!(!src.agc_enabled());
        src.set_agc(true).unwrap();
        assert!(src.agc_enabled());
        src.set_direct_sampling(2).unwrap();
        src.set_offset_tuning(true).unwrap();
        src.set_bias_tee(true).unwrap();
        assert_eq!(src.set_gain(12.34).unwrap(), 12.3);
        assert!(!src.agc_enabled());
        let cmds = server.join().unwrap();
        assert_eq!(
            cmds,
            vec![
                (CMD_SET_SAMPLE_RATE, 1_024_000),
                (CMD_SET_FREQ, 14_074_000),
                (CMD_SET_AGC_MODE, 0),
                // Signed ppm as two's complement.
                (CMD_SET_FREQ_CORRECTION, (-3i32) as u32),
                // 0 = tuner AGC, 1 = manual.
                (CMD_SET_GAIN_MODE, 0),
                (CMD_SET_DIRECT_SAMPLING, 2),
                (CMD_SET_OFFSET_TUNING, 1),
                (CMD_SET_BIAS_TEE, 1),
                (CMD_SET_GAIN_MODE, 1),
                (CMD_SET_GAIN, 123),
            ]
        );
        src.shutdown().unwrap();
    }
}
