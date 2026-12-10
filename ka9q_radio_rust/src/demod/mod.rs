//! Demodulators: linear/AM/SSB/CW, NBFM, WFM stereo, and spectrum analysis.

pub mod fm;
pub mod linear;
pub mod rds;
pub mod spectrum;
pub mod wfm;

use num_complex::Complex32;

use crate::modes::ChannelConfig;
use crate::status::DemodType;

/// Signal measurements produced by a demodulator for the status beacon.
#[derive(Debug, Clone)]
pub struct DemodStats {
    pub bb_power: f32, // power ratio
    pub n0: f32,       // power/Hz ratio
    pub foffset: f32,  // Hz
    pub pll_snr: f32,  // power ratio
    pub pll_lock: bool,
    pub pll_phase: f32, // radians
    pub pll_rotations: i64,
    pub fm_snr: f32, // power ratio
    pub peak_deviation: f32,
    pub pl_deviation: f32,
    pub output_power: f32,
    /// Actual output gain (amplitude ratio) after AGC / mode scaling.
    pub gain: f32,
    /// Current audio channel count when the demodulator can change it
    /// (WFM stereo/mono); 0 means "unchanged".
    pub output_channels: u8,
    pub squelch_open: bool,
    pub output_samples: u64,
}

impl Default for DemodStats {
    fn default() -> Self {
        Self {
            bb_power: f32::NAN,
            n0: f32::NAN,
            foffset: 0.0,
            pll_snr: f32::NAN,
            pll_lock: false,
            pll_phase: 0.0,
            pll_rotations: 0,
            fm_snr: f32::NAN,
            peak_deviation: 0.0,
            pl_deviation: 0.0,
            output_power: f32::NAN,
            gain: f32::NAN,
            output_channels: 0,
            squelch_open: true,
            output_samples: 0,
        }
    }
}

/// One block of demodulated audio (interleaved, float, nominal ±1).
#[derive(Debug, Clone)]
pub struct DemodBlock {
    pub samples: Vec<f32>,
    pub channels: u8,
    /// True when the squelch is closed; the RTP marker bit should be set.
    pub silent: bool,
    /// Zero-data, non-muted block.  This is the C squelch-tail cadence:
    /// `linear.c`/`fm.c` call `send_output(chan, NULL, N, false)` for every
    /// tail block, which flushes queued audio without advancing the RTP
    /// clock or adding samples to the stream.
    pub flush: bool,
    /// C `chan->response_needed`: force a status beacon after this block
    /// (`linear.c` case 3, `fm.c` case 4: "indicate squelch is closing").
    pub response_needed: bool,
}

impl DemodBlock {
    /// Muted block: `send_output(chan, NULL, N, true)`.  Carries `len` zero
    /// frames so the caller can advance the RTP clock by exactly `len`.
    pub fn silence(len: usize, channels: u8) -> Self {
        Self {
            samples: vec![0.0; len * channels as usize],
            channels,
            silent: true,
            flush: false,
            response_needed: false,
        }
    }

    /// Tail block: no audio, flush pending output, keep the timestamp.
    pub fn flush(channels: u8) -> Self {
        Self {
            samples: Vec::new(),
            channels,
            silent: false,
            flush: true,
            response_needed: false,
        }
    }

    /// Normal demodulated audio.
    pub fn audio(samples: Vec<f32>, channels: u8) -> Self {
        Self {
            samples,
            channels,
            silent: false,
            flush: false,
            response_needed: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// Dynamic demodulator.
pub enum Demod {
    Linear(linear::LinearDemod),
    Fm(fm::FmDemod),
    Wfm(wfm::WfmDemod),
    Spectrum(spectrum::SpectrumDemod),
    Idle,
}

impl Demod {
    /// Create a demodulator.  `input_rate` is the rate of the baseband
    /// delivered by the downconverter (for WFM this is the 256 kHz composite
    /// rate, not the configured audio sample rate).
    pub fn new(config: &ChannelConfig, blocktime: f64, input_rate: u32) -> Self {
        match config.demod {
            DemodType::Linear => Self::Linear(linear::LinearDemod::new(config, blocktime)),
            DemodType::Fm => Self::Fm(fm::FmDemod::new(config, blocktime)),
            DemodType::Wfm => Self::Wfm(wfm::WfmDemod::new(config, blocktime, input_rate)),
            DemodType::Spectrum | DemodType::Spectrum2 => {
                Self::Spectrum(spectrum::SpectrumDemod::new(config, blocktime, input_rate))
            }
            _ => Self::Idle,
        }
    }

    /// Demodulate one block of complex baseband at the channel output rate.
    pub fn process(&mut self, baseband: &[Complex32], n0: f32) -> DemodBlock {
        match self {
            Self::Linear(d) => d.process(baseband, n0),
            Self::Fm(d) => d.process(baseband, n0),
            Self::Wfm(d) => d.process(baseband, n0),
            Self::Spectrum(d) => d.process(baseband, n0),
            Self::Idle => DemodBlock::silence(0, 1),
        }
    }

    pub fn stats(&self) -> DemodStats {
        match self {
            Self::Linear(d) => d.stats(),
            Self::Fm(d) => d.stats(),
            Self::Wfm(d) => d.stats(),
            Self::Spectrum(d) => d.stats(),
            Self::Idle => DemodStats::default(),
        }
    }

    pub fn reset(&mut self) {
        match self {
            Self::Linear(d) => d.reset(),
            Self::Fm(d) => d.reset(),
            Self::Wfm(d) => d.reset(),
            Self::Spectrum(d) => d.reset(),
            Self::Idle => {}
        }
    }

    /// Apply live-tunable configuration fields without recreating the
    /// demodulator.
    ///
    /// This mirrors the in-place updates C performs on `chan->*` fields for
    /// gain, squelch, AGC, PLL, filter edges, tone and de-emphasis commands.
    /// Structural settings (mode, sample rate, channel count) still need a
    /// rebuild and are handled by [`Demod::new`].
    pub fn apply_config(&mut self, config: &ChannelConfig) {
        match self {
            Self::Linear(d) => d.apply_config(config),
            Self::Fm(d) => d.apply_config(config),
            Self::Wfm(d) => d.apply_config(config),
            // The spectrum analyzer's bin/RBW geometry is structural; base and
            // step are set directly on the demodulator.
            Self::Spectrum(_) | Self::Idle => {}
        }
    }
}

/// RMS of an interleaved float buffer.
pub fn block_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|x| x * x).sum();
    (sum / samples.len() as f32).sqrt()
}
