//! File / WAV IQ playback source.

use std::fs::File;
use std::io::{Read, Seek};
use std::path::PathBuf;

use num_complex::Complex32;

use super::Source;
use crate::audio::WavInfo;
use crate::{Error, Result};

pub struct FileSource {
    samples: Vec<Complex32>,
    pos: usize,
    samprate: f64,
    frequency: f64,
    real: bool,
    looping: bool,
    path: PathBuf,
    channels: u16,
}

impl FileSource {
    pub fn open(path: PathBuf, samprate: f64, frequency: f64, looping: bool) -> Result<Self> {
        let mut file = File::open(&path)?;
        let is_wav = {
            let mut magic = [0u8; 12];
            let n = file.read(&mut magic)?;
            file.seek(std::io::SeekFrom::Start(0))?;
            n >= 12 && &magic[0..4] == b"RIFF" && &magic[8..12] == b"WAVE"
        };
        let (samples, rate, real, channels) = if is_wav {
            let info = WavInfo::read(&mut file)?;
            let interleaved = info.read_samples(&mut file)?;
            let channels = info.channels.max(1);
            let real = channels == 1;
            let samples = if channels == 2 {
                interleaved
                    .chunks_exact(2)
                    .map(|c| Complex32::new(c[0], c[1]))
                    .collect()
            } else {
                interleaved
                    .iter()
                    .map(|&x| Complex32::new(x, 0.0))
                    .collect()
            };
            (samples, info.sample_rate as f64, real, channels)
        } else {
            let mut raw = Vec::new();
            file.read_to_end(&mut raw)?;
            let mut samples = Vec::with_capacity(raw.len() / 4);
            for c in raw.chunks_exact(4) {
                let i = i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0;
                let q = i16::from_le_bytes([c[2], c[3]]) as f32 / 32768.0;
                samples.push(Complex32::new(i, q));
            }
            (samples, samprate, false, 2)
        };
        if samples.is_empty() {
            return Err(Error::other(format!("empty IQ file {}", path.display())));
        }
        Ok(Self {
            samples,
            pos: 0,
            samprate: if rate > 0.0 { rate } else { samprate },
            frequency,
            real,
            looping,
            path,
            channels,
        })
    }
}

impl Source for FileSource {
    fn sample_rate(&self) -> f64 {
        self.samprate
    }
    fn frequency(&self) -> f64 {
        self.frequency
    }
    fn is_real(&self) -> bool {
        self.real
    }
    fn description(&self) -> String {
        format!("file:{}", self.path.display())
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut written = 0;
        while written < buf.len() {
            let remaining = self.samples.len() - self.pos;
            if remaining == 0 {
                if self.looping {
                    self.pos = 0;
                    continue;
                }
                break;
            }
            let n = remaining.min(buf.len() - written);
            buf[written..written + n].copy_from_slice(&self.samples[self.pos..self.pos + n]);
            self.pos += n;
            written += n;
        }
        Ok(written)
    }
    fn tune(&mut self, hz: f64) -> Result<f64> {
        self.frequency = hz;
        Ok(hz)
    }
    fn samples(&self) -> u64 {
        self.pos as u64
    }
    fn set_bias_tee(&mut self, _on: bool) -> Result<()> {
        Ok(())
    }
    fn shutdown(&mut self) -> Result<()> {
        Ok(())
    }
}

impl FileSource {
    pub fn channels(&self) -> u16 {
        self.channels
    }
}
