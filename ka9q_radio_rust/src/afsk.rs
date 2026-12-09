//! Bell 202 AFSK demodulator (1200 baud, mark 1200 Hz, space 2200 Hz) used by
//! APRS/AX.25 packet radio.

use num_complex::Complex32;

use crate::ax25::HdlcDecoder;

/// Noncoherent mark/space correlator.
#[derive(Debug, Clone)]
pub struct Afsk1200 {
    fs: f64,
    mark: Complex32,
    space: Complex32,
    mark_step: Complex32,
    space_step: Complex32,
    /// Bit-clock accumulator, 0..1.
    bit_phase: f64,
    /// Current mark/space energies accumulated over the bit window.
    mark_corr: Complex32,
    space_corr: Complex32,
    samples: u32,
    samples_per_bit: f64,
    /// Previous mark-minus-space discriminator value (NRZI reference).
    last_val: f32,
    hdlc: HdlcDecoder,
}

impl Afsk1200 {
    pub fn new(sample_rate: u32) -> Self {
        Self::with_phase(sample_rate, 0.0)
    }

    pub fn with_phase(sample_rate: u32, phase: f64) -> Self {
        let fs = sample_rate.max(8000) as f64;
        Self {
            fs,
            mark: Complex32::new(1.0, 0.0),
            space: Complex32::new(1.0, 0.0),
            mark_step: step(1200.0, fs),
            space_step: step(2200.0, fs),
            bit_phase: phase,
            mark_corr: Complex32::new(0.0, 0.0),
            space_corr: Complex32::new(0.0, 0.0),
            samples: 0,
            samples_per_bit: fs / 1200.0,
            last_val: 0.0,
            hdlc: HdlcDecoder::new(),
        }
    }

    pub fn reset(&mut self) {
        self.mark = Complex32::new(1.0, 0.0);
        self.space = Complex32::new(1.0, 0.0);
        self.bit_phase = 0.0;
        self.mark_corr = Complex32::new(0.0, 0.0);
        self.space_corr = Complex32::new(0.0, 0.0);
        self.samples = 0;
        self.last_val = 0.0;
        self.hdlc.reset();
    }

    /// Feed one audio sample; returns any completed AX.25 frames.
    pub fn push(&mut self, x: f32) -> Vec<Vec<u8>> {
        let s = Complex32::new(x, 0.0);
        self.mark_corr += s * self.mark.conj();
        self.space_corr += s * self.space.conj();
        self.mark *= self.mark_step;
        self.space *= self.space_step;
        self.samples += 1;
        self.bit_phase += 1.0 / self.samples_per_bit;
        let mut out = Vec::new();
        if self.bit_phase >= 1.0 {
            self.bit_phase -= 1.0;
            // Bell 202 AX.25 is NRZI: no transition is a 1, a transition is
            // a 0.  C compares the current discriminator sign with the
            // previous symbol (packetd.c).
            let cur_val = self.mark_corr.norm_sqr() - self.space_corr.norm_sqr();
            let bit = cur_val * self.last_val >= 0.0;
            self.last_val = cur_val;
            if self.hdlc.push_bit(bit) {
                if let Some(frame) = self.hdlc.frames.pop() {
                    out.push(frame);
                }
            }
            self.mark_corr = Complex32::new(0.0, 0.0);
            self.space_corr = Complex32::new(0.0, 0.0);
            self.samples = 0;
        }
        out
    }

    pub fn push_samples(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for &x in samples {
            frames.extend(self.push(x));
        }
        frames
    }

    pub fn good_frames(&self) -> u64 {
        self.hdlc.good_frames
    }
    pub fn bad_frames(&self) -> u64 {
        self.hdlc.bad_frames
    }
}

fn step(freq: f64, fs: f64) -> Complex32 {
    let a = std::f64::consts::TAU * freq / fs;
    Complex32::new(a.cos() as f32, a.sin() as f32)
}

/// Modulate AX.25 bytes as Bell 202 AFSK (for testing/`packetd` replay).
pub fn modulate(data: &[u8], sample_rate: u32) -> Vec<f32> {
    let fs = sample_rate as f64;
    let spb = fs / 1200.0;
    let mut out = Vec::with_capacity((data.len() * 8 + 32) * spb as usize);
    let mut phase = 0.0f64;
    // NRZI: 1 = no transition, 0 = transition.  Start on mark.
    let mut tone = true;
    let mut push_bit = |bit: bool, out: &mut Vec<f32>, phase: &mut f64| {
        if !bit {
            tone = !tone;
        }
        let freq = if tone { 1200.0 } else { 2200.0 };
        let n = spb.round() as usize;
        for _ in 0..n {
            out.push((*phase).sin() as f32 * 0.5);
            *phase = (*phase + std::f64::consts::TAU * freq / fs).rem_euclid(std::f64::consts::TAU);
        }
    };
    // Flags
    for _ in 0..2 {
        let flag = [false, true, true, true, true, true, true, false];
        for b in flag {
            push_bit(b, &mut out, &mut phase);
        }
    }
    let mut ones = 0;
    for &byte in data {
        for i in 0..8 {
            let bit = (byte >> i) & 1 != 0;
            push_bit(bit, &mut out, &mut phase);
            if bit {
                ones += 1;
                if ones == 5 {
                    push_bit(false, &mut out, &mut phase);
                    ones = 0;
                }
            } else {
                ones = 0;
            }
        }
    }
    for _ in 0..2 {
        let flag = [false, true, true, true, true, true, true, false];
        for b in flag {
            push_bit(b, &mut out, &mut phase);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::{Address, Ax25Frame};

    #[test]
    fn modulate_demodulate() {
        let f = Ax25Frame {
            destination: Address::new("APRS", 0),
            source: Address::new("N0CALL", 1),
            digipeaters: vec![],
            control: 0x03,
            pid: Some(0xf0),
            info: b">test packet".to_vec(),
        };
        let data = f.encode();
        let audio = modulate(&data, 24000);
        let mut demod = Afsk1200::new(24000);
        let frames = demod.push_samples(&audio);
        assert!(
            !frames.is_empty(),
            "good={} bad={}",
            demod.good_frames(),
            demod.bad_frames()
        );
    }
}

/// Several AFSK demodulators running at different bit-clock phases.  One of
/// them will be aligned with an arbitrary incoming stream.
pub struct AfskBank {
    demod: Vec<Afsk1200>,
    seen: std::collections::HashSet<Vec<u8>>,
    pub good_frames: u64,
    pub bad_frames: u64,
}

impl AfskBank {
    pub fn new(sample_rate: u32) -> Self {
        let demod = (0..8)
            .map(|i| Afsk1200::with_phase(sample_rate, i as f64 / 8.0))
            .collect();
        Self {
            demod,
            seen: std::collections::HashSet::new(),
            good_frames: 0,
            bad_frames: 0,
        }
    }

    pub fn push_samples(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for d in &mut self.demod {
            for f in d.push_samples(samples) {
                self.good_frames += 1;
                if self.seen.insert(f.clone()) {
                    out.push(f);
                }
            }
        }
        for d in &self.demod {
            self.bad_frames = self.bad_frames.max(d.bad_frames());
        }
        out
    }
}
