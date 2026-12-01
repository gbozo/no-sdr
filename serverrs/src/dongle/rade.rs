//! Server-side FreeDV RADE decoder.
//!
//! The RADE waveform is SSB audio carrying a neural speech vocoder. It is
//! decoded by the native `freedv-ka9q` helper (stdin int16 PCM, stdout decoded
//! int16 PCM), then the decoded speech is encoded with the client's selected
//! audio codec: Opus/Opus HQ, ADPCM, or raw PCM.

use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use num_complex::Complex32;

use crate::codec::{ImaAdpcmEncoder, OpusEncoder, OpusEncoderConfig};
use crate::demod::{Demodulator, SsbDemod, SsbMode};
use crate::dongle::opus_pipeline::bitrate_for_quality;

const OUTPUT_CHANNEL_RATE: i32 = 48_000;
const MAX_DECODED_QUEUE: usize = 8_000;

pub enum RadePacket {
    Opus {
        packet: Vec<u8>,
        samples: usize,
        channels: usize,
    },
    Adpcm {
        data: Vec<u8>,
        samples: usize,
    },
    Pcm {
        samples: Vec<i16>,
    },
}

struct RadeChild {
    child: Child,
    stdin: Option<ChildStdin>,
    queue: Arc<Mutex<VecDeque<i16>>>,
    alive: Arc<AtomicBool>,
}

impl RadeChild {
    fn spawn(input_rate: i32) -> Result<Self> {
        let binary = std::env::current_exe().context("resolve server binary for RADE helper")?;
        let mut command = Command::new(&binary);
        command.args([
            "--rade-helper",
            "--input-rate",
            &input_rate.to_string(),
        ]);
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::null());

        let mut child = command
            .spawn()
            .with_context(|| format!("failed to start RADE helper {}", binary.display()))?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("FreeDV RADE binary has no stdout"))?;

        // Catch an immediately failing binary (missing shared library, wrong
        // architecture) instead of leaving a dead decoder attached.
        thread::sleep(Duration::from_millis(120));
        if let Ok(Some(status)) = child.try_wait() {
            bail!("FreeDV RADE binary exited immediately ({status})");
        }

        let queue = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_DECODED_QUEUE)));
        let alive = Arc::new(AtomicBool::new(true));

        let reader_queue = queue.clone();
        let reader_alive = alive.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut bytes = [0u8; 4096];
            loop {
                match reader.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => {
                        let n = n & !1;
                        if n == 0 {
                            continue;
                        }
                        let mut queue = reader_queue.lock().unwrap();
                        for chunk in bytes[..n].chunks_exact(2) {
                            queue.push_back(i16::from_le_bytes([chunk[0], chunk[1]]));
                        }
                        while queue.len() > MAX_DECODED_QUEUE {
                            queue.pop_front();
                        }
                    }
                    Err(_) => break,
                }
            }
            reader_alive.store(false, Ordering::Relaxed);
        });

        Ok(Self {
            child,
            stdin,
            queue,
            alive,
        })
    }

    fn write_pcm(&mut self, samples: &[i16]) -> Result<()> {
        if !self.alive.load(Ordering::Relaxed) {
            bail!("FreeDV RADE decoder exited");
        }
        let Some(stdin) = self.stdin.as_mut() else {
            bail!("FreeDV RADE decoder stdin closed");
        };
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        stdin.write_all(&bytes)?;
        Ok(())
    }

    fn drain(&self, max: usize) -> Vec<i16> {
        let mut queue = self.queue.lock().unwrap();
        let take = max.min(queue.len());
        queue.drain(..take).collect()
    }

    fn close(&mut self) {
        self.stdin.take();
        let _ = self.child.try_wait();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.alive.store(false, Ordering::Relaxed);
    }
}

impl Drop for RadeChild {
    fn drop(&mut self) {
        self.close();
    }
}

enum Sink {
    Opus(OpusEncoder),
    Adpcm(ImaAdpcmEncoder),
    Pcm,
}

pub struct RadePipeline {
    demod: SsbDemod,
    mode: String,
    sample_rate: i32,
    bandwidth: i32,

    input_pcm: Vec<i16>,

    child: RadeChild,
    decoded_f32: Vec<f32>,
    output_pcm: Vec<i16>,

    sink: Sink,
    adpcm_buf: Vec<u8>,
    closed: bool,
}

impl RadePipeline {
    pub fn new(
        mode: &str,
        sample_rate: i32,
        bandwidth: i32,
        codec: &str,
        complexity: i32,
    ) -> Result<Self> {
        let mode = mode.to_lowercase();
        if mode != "usb" && mode != "lsb" {
            bail!("FreeDV RADE requires USB or LSB (current mode: {mode})");
        }
        if sample_rate <= 0 {
            bail!("FreeDV RADE: invalid input sample rate {sample_rate}");
        }

        let mut demod = SsbDemod::new(if mode == "usb" {
            SsbMode::Usb
        } else {
            SsbMode::Lsb
        });
        demod
            .init(sample_rate as f64)
            .map_err(|e| anyhow::anyhow!("FreeDV RADE demod init: {e}"))?;
        if bandwidth > 0 {
            demod.set_bandwidth(bandwidth as f64);
        }

        let sink = match codec {
            "none" => Sink::Pcm,
            "adpcm" => Sink::Adpcm(ImaAdpcmEncoder::new()),
            _ => Sink::Opus(
                OpusEncoder::new(OpusEncoderConfig {
                    sample_rate: OUTPUT_CHANNEL_RATE,
                    channels: 1,
                    bitrate: bitrate_for_quality(codec, 1),
                    complexity,
                })
                .map_err(|e| anyhow::anyhow!("FreeDV RADE Opus encoder: {e}"))?,
            ),
        };

        Ok(Self {
            demod,
            mode,
            sample_rate,
            bandwidth,
            input_pcm: Vec::new(),
            child: RadeChild::spawn(sample_rate)?,
            decoded_f32: Vec::new(),
            output_pcm: Vec::new(),
            sink,
            adpcm_buf: Vec::new(),
            closed: false,
        })
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn sample_rate(&self) -> i32 {
        self.sample_rate
    }

    pub fn set_bandwidth(&mut self, bandwidth: i32) {
        self.bandwidth = bandwidth;
        if bandwidth > 0 {
            self.demod.set_bandwidth(bandwidth as f64);
        }
    }

    pub fn update_sample_rate(&mut self, sample_rate: i32) -> Result<()> {
        if sample_rate <= 0 {
            bail!("FreeDV RADE: invalid input sample rate {sample_rate}");
        }
        self.sample_rate = sample_rate;
        self.child.close();
        self.child = RadeChild::spawn(sample_rate)?;
        self.demod
            .init(sample_rate as f64)
            .map_err(|e| anyhow::anyhow!("FreeDV RADE demod init: {e}"))?;
        if self.bandwidth > 0 {
            self.demod.set_bandwidth(self.bandwidth as f64);
        }
        Ok(())
    }

    pub fn set_mode(&mut self, mode: &str) -> Result<()> {
        let mode = mode.to_lowercase();
        if mode != "usb" && mode != "lsb" {
            bail!("FreeDV RADE requires USB or LSB (current mode: {mode})");
        }
        let mut demod = SsbDemod::new(if mode == "usb" {
            SsbMode::Usb
        } else {
            SsbMode::Lsb
        });
        demod
            .init(self.sample_rate as f64)
            .map_err(|e| anyhow::anyhow!("FreeDV RADE demod init: {e}"))?;
        if self.bandwidth > 0 {
            demod.set_bandwidth(self.bandwidth as f64);
        }
        self.demod = demod;
        self.mode = mode;
        Ok(())
    }

    pub fn process(&mut self, iq_int16: &[i16]) -> Vec<RadePacket> {
        if self.closed || iq_int16.len() < 2 {
            return Vec::new();
        }

        let samples = iq_int16.len() / 2;
        let complex: Vec<Complex32> = (0..samples)
            .map(|i| {
                Complex32::new(
                    iq_int16[i * 2] as f32 / 32768.0,
                    iq_int16[i * 2 + 1] as f32 / 32768.0,
                )
            })
            .collect();
        let audio = self.demod.process(&complex);
        if audio.is_empty() {
            return Vec::new();
        }

        self.input_pcm.clear();
        self.input_pcm.extend(
            audio
                .iter()
                .map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16),
        );

        if let Err(error) = self.child.write_pcm(&self.input_pcm) {
            tracing::warn!(%error, "FreeDV RADE input failed");
            self.closed = true;
            return Vec::new();
        }

        let decoded = self.child.drain(2_880); // 60 ms of 48 kHz speech
        if decoded.is_empty() {
            return Vec::new();
        }

        self.decoded_f32.clear();
        self.decoded_f32
            .extend(decoded.iter().map(|s| *s as f32 / 32768.0));
        self.output_pcm.clear();
        self.output_pcm.extend(decoded);

        match &mut self.sink {
            Sink::Opus(encoder) => {
                let packets = encoder.encode(&self.output_pcm);
                packets
                    .into_iter()
                    .map(|packet| RadePacket::Opus {
                        packet: packet.data,
                        samples: packet.samples,
                        channels: packet.channels,
                    })
                    .collect()
            }
            Sink::Adpcm(encoder) => {
                let needed = self.output_pcm.len().div_ceil(2);
                if self.adpcm_buf.len() < needed {
                    self.adpcm_buf.resize(needed, 0);
                }
                let written = encoder.encode_into(&self.output_pcm, &mut self.adpcm_buf);
                vec![RadePacket::Adpcm {
                    data: self.adpcm_buf[..written].to_vec(),
                    samples: self.output_pcm.len(),
                }]
            }
            Sink::Pcm => vec![RadePacket::Pcm {
                samples: self.output_pcm.clone(),
            }],
        }
    }

    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.child.close();
        if let Sink::Opus(encoder) = &mut self.sink {
            encoder.close();
        }
    }
}
