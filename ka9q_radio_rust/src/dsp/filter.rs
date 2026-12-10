//! Fast-convolution (overlap-save) multichannel filtering (`filter.c`).
//!
//! The front end computes one forward FFT per block.  Each channel selects
//! the bins around its tuning offset, multiplies by a Kaiser-windowed
//! bandpass response, and performs an inverse FFT at a lower ("output")
//! transform size.  That gives independent tuning, bandwidth and output
//! sample rate per channel at the cost of one IFFT per channel.

use std::f32::consts::TAU;

use num_complex::Complex32;
use std::sync::Arc;

use super::fft::{plan, FftPlan};
use super::nco::{nco, set_nco, Phase};
use super::window::{make_kaiser, WindowType};

/// Immutable geometry shared by the input filter and every output filter that
/// hangs off it.  Mirrors the `L`, `M`, `N` and `Overlap` values in filter.c.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputSpec {
    /// Input data block length `L`.
    pub block_len: usize,
    /// Filter impulse response length `M` (`M - 1` is the FIR order).
    pub impulse_len: usize,
    /// FFT size `N = L + M - 1`.
    pub points: usize,
    /// Fast-convolution overlap factor (`5` means 20% overlap).
    pub overlap: usize,
    /// True when the front end delivers real samples (stored as I with Q=0).
    /// C's REAL path adds 3 dB because only one side of the Hermitian
    /// spectrum is used.
    pub input_real: bool,
}

impl InputSpec {
    /// The decimation/interpolation ratio between the input and an output
    /// filter of `out_len` samples per block.  `None` means the ratio is not
    /// an exact integer number of FFT bins.
    pub fn output_points(&self, out_len: usize) -> Option<usize> {
        let num = out_len.checked_mul(self.points)?;
        if num % self.block_len == 0 {
            Some(num / self.block_len)
        } else {
            None
        }
    }
}

/// One block of assembled input data, before its forward FFT has run.
///
/// The input thread only has to copy samples into `time`; a worker thread (or
/// the same thread when `fft-threads = 0`) runs [`TimeBlock::complete`].  This
/// is the Rust equivalent of the `struct fft_job` queue in filter.c.
pub struct TimeBlock {
    pub jobnum: u64,
    pub sample_index: u64,
    pub block_len: usize,
    pub points: usize,
    pub time: Vec<Complex32>,
    plan: Arc<FftPlan>,
}

impl TimeBlock {
    /// Run the forward FFT and turn this into a published [`InputFrame`].
    pub fn complete(mut self) -> InputFrame {
        self.plan.forward(&mut self.time);
        InputFrame {
            jobnum: self.jobnum,
            sample_index: self.sample_index,
            block_len: self.block_len,
            points: self.points,
            spectrum: self.time,
        }
    }
}

/// One block of input data and its frequency-domain representation.
#[derive(Debug, Clone)]
pub struct InputFrame {
    /// Monotonic job number assigned when the block was assembled.
    pub jobnum: u64,
    /// Sample index of the first sample in the block (valid output region).
    pub sample_index: u64,
    /// Input block length `L`.
    pub block_len: usize,
    /// FFT size `N`.
    pub points: usize,
    /// Full complex spectrum, length `N`, bin 0 = DC.
    pub spectrum: Vec<Complex32>,
}

impl InputFrame {
    /// The complex baseband block, reconstructed from the spectrum (mostly for
    /// tests and the spectrum demodulator).
    pub fn time_domain(&self) -> Vec<Complex32> {
        let mut b = self.spectrum.clone();
        let plan = plan(self.points);
        plan.inverse(&mut b);
        b[self.points - self.block_len..].to_vec()
    }

    /// The whole `points`-sample overlap-save window, reconstructed from the
    /// spectrum.  This is exactly the time-domain data the input FFT was run
    /// on: the `(points - block_len)` history samples followed by the
    /// `block_len` new samples whose first index is [`Self::sample_index`].
    ///
    /// `spectrum` is a complete, unnormalized complex DFT of that window
    /// (`filter.c` keeps every bin), so the normalized inverse transform
    /// recovers the samples up to float roundoff.  Used by the wideband
    /// spectrum demodulator, which needs raw samples for windowing and
    /// averaging like `wideband_poll()` in spectrum.c.
    pub fn time_domain_full(&self) -> Vec<Complex32> {
        let mut b = self.spectrum.clone();
        let plan = plan(self.points);
        plan.inverse(&mut b);
        b
    }

    /// Number of history samples that precede the valid block in
    /// [`Self::time_domain_full`] (the `M - 1` guard samples of overlap-save).
    pub fn history_len(&self) -> usize {
        self.points.saturating_sub(self.block_len)
    }
}

/// Shared input half of the fast convolver.
pub struct FilterInput {
    pub block_len: usize,
    pub impulse_len: usize,
    pub points: usize,
    pub overlap: usize,
    input_real: bool,
    /// Previous `N - L` samples, used for overlap-save.
    history: Vec<Complex32>,
    pending: Vec<Complex32>,
    sample_index: u64,
    jobnum: u64,
    plan: Arc<FftPlan>,
}

impl FilterInput {
    /// Create an input filter.  `overlap` is the fast-convolution overlap
    /// factor (5 means 20% overlap), matching the C `overlap` config key.
    ///
    /// As in the C original, `M = L / (overlap - 1) + 1` and `N = L + M - 1`.
    /// `N` is deliberately *not* rounded up to a "nice" FFT length: keeping
    /// the exact ratio `N / L = overlap / (overlap - 1)` is what makes every
    /// output sample rate an exact integer number of bins (see
    /// [`InputSpec::output_points`]).
    pub fn new(block_len: usize, _sample_rate: f64, overlap: usize) -> Self {
        let block_len = block_len.max(8);
        let overlap = overlap.max(2);
        let impulse_len = block_len / (overlap - 1) + 1;
        let points = block_len + impulse_len - 1;
        Self::with_geometry(block_len, impulse_len, points, overlap)
    }

    /// Create an input filter with an explicit (power-of-two style) FFT size.
    /// Used for the secondary `filter2` stage, matching `create_filter2` in
    /// radio.c, where `N = round2(2 * L)`.
    pub fn with_points(block_len: usize, points: usize) -> Self {
        let block_len = block_len.max(8).min(points.saturating_sub(1).max(8));
        let impulse_len = points.saturating_sub(block_len) + 1;
        let overlap = (points / block_len).max(2);
        Self::with_geometry(block_len, impulse_len, points, overlap)
    }

    fn with_geometry(block_len: usize, impulse_len: usize, points: usize, overlap: usize) -> Self {
        let plan = plan(points);
        Self {
            block_len,
            impulse_len,
            points,
            overlap,
            input_real: false,
            history: vec![Complex32::new(0.0, 0.0); points],
            pending: Vec::with_capacity(points * 2),
            sample_index: 0,
            jobnum: 0,
            plan,
        }
    }

    pub fn spec(&self) -> InputSpec {
        InputSpec {
            block_len: self.block_len,
            impulse_len: self.impulse_len,
            points: self.points,
            overlap: self.overlap,
            input_real: self.input_real,
        }
    }

    /// Tell the filter bank that the front end delivers real samples.
    pub fn set_real_input(&mut self, real: bool) {
        self.input_real = real;
    }

    /// The impulse length in seconds.
    pub fn impulse_time(&self, sample_rate: f64) -> f64 {
        self.impulse_len as f64 / sample_rate
    }

    /// Feed samples and return any assembled blocks, without running the FFT.
    /// The caller completes them (on a worker thread or inline).
    pub fn push_blocks(&mut self, samples: &[Complex32]) -> Vec<TimeBlock> {
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= self.block_len {
            let block: Vec<Complex32> = self.pending.drain(0..self.block_len).collect();
            // Build [history (N-L), block (L)].
            let guard = self.points - self.block_len;
            let mut time = vec![Complex32::new(0.0, 0.0); self.points];
            time[..guard].copy_from_slice(&self.history[..guard]);
            time[guard..].copy_from_slice(&block);
            // Save the last N-L samples of this window as the next history.
            if guard > 0 {
                self.history[..guard].copy_from_slice(&time[self.block_len..]);
            }
            out.push(TimeBlock {
                jobnum: self.jobnum,
                sample_index: self.sample_index,
                block_len: self.block_len,
                points: self.points,
                time,
                plan: self.plan.clone(),
            });
            self.jobnum += 1;
            self.sample_index += self.block_len as u64;
        }
        out
    }

    /// Feed samples and return any completed frames (inline FFT).
    pub fn push(&mut self, samples: &[Complex32]) -> Vec<InputFrame> {
        self.push_blocks(samples)
            .into_iter()
            .map(TimeBlock::complete)
            .collect()
    }

    /// Reset filter state (e.g. after retuning the front end).
    pub fn reset(&mut self) {
        self.history.fill(Complex32::new(0.0, 0.0));
        self.pending.clear();
        self.sample_index = 0;
        self.jobnum = 0;
    }
}

/// The output half of the fast convolver: one per channel.
pub struct FilterOutput {
    pub block_len: usize,
    pub out_points: usize,
    pub out_rate: f64,
    pub input_points: usize,
    pub input_block_len: usize,
    pub overlap: usize,
    input_real: bool,
    pub low: f32,
    pub high: f32,
    pub kaiser_beta: f32,
    pub shift: i32,
    pub fine_offset: f64,
    /// Independent-sideband mode: unpack LSB/USB into I/Q before the IFFT.
    pub isb: bool,
    /// Real output (`filter.c` `REAL` output).  Only the non-negative half of
    /// the output spectrum is selected; it is mirrored onto the negative
    /// frequencies before the IFFT so the time-domain result is real.  This is
    /// the software equivalent of FFTW's c2r transform and is required for
    /// `wfm.c`'s `mono.output.r` path.
    pub output_real: bool,
    response: Vec<Complex32>,
    plan: Arc<FftPlan>,
    /// Fine-tuning NCO phase (1/2^64 cycle units), just like `chan->fine_phase`.
    fine_phase: Phase,
    /// Linear sweep rate in Hz/s (`chan->tune.sweep_rate`), applied as an
    /// intra-block NCO chirp like radio.c.
    fine_slope: f64,
    /// Per-block phase correction when the FFT bin shift is not a multiple of
    /// the overlap factor (`chan->filter.phase_adjust`).
    phase_adjust: Phase,
    /// Last bin shift; `i32::MIN` forces the phase adjustment on first tune.
    bin_shift: i32,
    work: Vec<Complex32>,
    /// Scratch buffer used by [`FilterOutput::process`].
    process_buf: Vec<Complex32>,
}

impl FilterOutput {
    /// Create a filter output for `out_rate` and the given relative edges in
    /// Hz.  `input` provides the input FFT size and block length.
    pub fn new(input: &FilterInput, out_rate: f64, blocktime: f64) -> Self {
        Self::new_spec(input.spec(), out_rate, blocktime)
    }

    /// Create a filter output from a reusable [`InputSpec`] (used by channel
    /// worker threads, which do not own the input filter state).
    pub fn new_spec(spec: InputSpec, out_rate: f64, blocktime: f64) -> Self {
        let out_len = ((out_rate * blocktime).round() as usize).max(8);
        let out_points = spec.output_points(out_len).unwrap_or_else(|| {
            ((out_len as f64 * spec.points as f64 / spec.block_len as f64).round() as usize).max(1)
        });
        Self::with_len(spec, out_len, out_points, out_rate)
    }

    /// Create an output filter with an explicit output block length.  Used for
    /// `filter2` and the WFM composite filter bank, where the output length is
    /// chosen independently of `out_rate * blocktime`.
    pub fn with_len(spec: InputSpec, out_len: usize, out_points: usize, out_rate: f64) -> Self {
        let out_len = out_len.max(8);
        let out_points = out_points.max(out_len + 1);
        let plan = plan(out_points);
        Self {
            block_len: out_len,
            out_points,
            out_rate,
            input_points: spec.points,
            input_block_len: spec.block_len,
            overlap: spec.overlap.max(2),
            input_real: spec.input_real,
            low: (-out_rate / 2.0 * 0.8) as f32,
            high: (out_rate / 2.0 * 0.8) as f32,
            kaiser_beta: 11.0,
            shift: 0,
            fine_offset: 0.0,
            isb: false,
            output_real: false,
            response: vec![Complex32::new(0.0, 0.0); out_points],
            plan,
            fine_phase: 0,
            fine_slope: 0.0,
            phase_adjust: 0,
            bin_shift: i32::MIN,
            work: vec![Complex32::new(0.0, 0.0); out_points],
            process_buf: vec![Complex32::new(0.0, 0.0); out_len],
        }
    }

    /// Set the complex bandpass edges (Hz relative to the output rate).
    pub fn set_filter(&mut self, low: f32, high: f32, kaiser_beta: f32) {
        // `set_filter()` in filter.c folds the edges onto the positive side
        // for REAL output filters: a real filter cannot cross DC.
        let (low, high) = if self.output_real {
            (low.abs(), high.abs())
        } else {
            (low, high)
        };
        let mut low = low.clamp(-self.out_rate as f32 / 2.0, self.out_rate as f32 / 2.0);
        let mut high = high.clamp(-self.out_rate as f32 / 2.0, self.out_rate as f32 / 2.0);
        if low > high {
            std::mem::swap(&mut low, &mut high);
        }
        if (low - self.low).abs() < 1e-6
            && (high - self.high).abs() < 1e-6
            && (kaiser_beta - self.kaiser_beta).abs() < 1e-6
            && self.response.iter().any(|z| z.norm_sqr() > 0.0)
        {
            return;
        }
        self.low = low;
        self.high = high;
        self.kaiser_beta = kaiser_beta;
        self.build_response();
    }

    /// Select real (c2r-style) output instead of a complex one.
    ///
    /// Real output is only usable without baseband fine tuning (as in
    /// `wfm.c`'s L+R filter).  Switching folds the stored edges onto the
    /// positive side and rebuilds the response when one already exists, so
    /// callers may set the mode either before or after [`Self::set_filter`].
    pub fn set_output_real(&mut self, real: bool) {
        if self.output_real == real {
            return;
        }
        self.output_real = real;
        if real {
            self.low = self.low.abs();
            self.high = self.high.abs();
            if self.response.iter().any(|z| z.norm_sqr() > 0.0) {
                self.build_response();
            }
        }
    }

    /// Rebuild the frequency response.  Edges are relative to the output
    /// sample rate, exactly like `set_filter()` in the C code.
    fn build_response(&mut self) {
        let n = self.out_points;
        let l = self.block_len;
        let m = n.saturating_sub(l) + 1;
        let fs = self.out_rate as f32;
        let bw2 = if (self.high - self.low).abs() < 1e-6 {
            0.0001
        } else {
            (self.high - self.low).abs() / 2.0 / fs
        };
        let center = (self.high + self.low) / 2.0 / fs;
        let window = make_kaiser(m, self.kaiser_beta);
        let mut time = vec![Complex32::new(0.0, 0.0); n];
        let mut window_gain = 0.0f32;
        let mid = (m - 1) as f32 / 2.0;
        for i in 0..m {
            let x = i as f32 - mid;
            let r = window[i] * 2.0 * bw2 * sinc_f32(2.0 * bw2 * x);
            window_gain += r;
            let phase = TAU * center * x;
            time[i] = Complex32::new(phase.cos(), phase.sin()) * r;
        }
        if window_gain.abs() < 1e-30 {
            window_gain = 1.0;
        }
        // C's REAL input path adds sqrt(2) because only one half of the
        // Hermitian spectrum is selected.  Our real sources are represented as
        // I + j0 and still use the positive half only, so the same correction
        // applies.
        let input_gain = if self.input_real {
            std::f32::consts::SQRT_2
        } else {
            1.0
        };
        let fft_scale = self.out_points as f32 / self.input_points as f32 * input_gain;
        for v in time.iter_mut().take(m) {
            *v = *v / window_gain * fft_scale;
        }
        let plan = plan(n);
        plan.forward(&mut time);
        self.response = time;
    }

    /// Select the bins for this channel from the input frame and produce the
    /// complex output block.  For a real-output filter the imaginary part is
    /// zero.
    pub fn process(&mut self, frame: &InputFrame) -> &[Complex32] {
        self.select_and_ifft(frame);
        let n_out = self.out_points;
        let start = n_out - self.block_len;
        let mut buf = std::mem::take(&mut self.process_buf);
        buf.clear();
        buf.extend_from_slice(&self.work[start..]);
        if self.output_real {
            // No baseband fine tuning for real output (filter.c never calls
            // mixdown() on a REAL filter).
            for z in buf.iter_mut() {
                z.im = 0.0;
            }
        } else {
            self.mix_fine_tuning(&mut buf);
        }
        self.process_buf = buf;
        &self.process_buf
    }

    /// Like [`process`] but writes into `output` and applies fine tuning.
    pub fn process_into(&mut self, frame: &InputFrame, output: &mut Vec<Complex32>) {
        self.select_and_ifft(frame);
        let n_out = self.out_points;
        let start = n_out - self.block_len;
        output.clear();
        output.extend_from_slice(&self.work[start..]);
        if self.output_real {
            for z in output.iter_mut() {
                z.im = 0.0;
            }
        } else {
            self.mix_fine_tuning(output);
        }
    }

    fn select_and_ifft(&mut self, frame: &InputFrame) {
        let n_out = self.out_points;
        if self.output_real {
            // REAL output is always selected from the non-negative half of
            // the output spectrum and mirrored; see select_real_output().
            // That path also enforces real DC/Nyquist bins.
            self.select_real_output(frame);
        } else {
            let n_in = frame.points as i64;
            if self.input_real {
                self.select_real_bins(frame);
            } else {
                let start = self.shift as i64 - (n_out as i64) / 2;
                let half = n_out / 2;
                // Match filter.c's complex->complex case: bin indexes outside
                // the master spectrum are zero, not wrapped (important when a
                // channel interpolates to a rate higher than the front end).
                let lo = -(n_in / 2);
                let hi = lo + n_in;
                for i in 0..n_out {
                    let q = start + i as i64;
                    let dst = (i + half) % n_out;
                    if q < lo || q >= hi {
                        self.work[dst] = Complex32::new(0.0, 0.0);
                    } else {
                        let src = if q < 0 { q + n_in } else { q };
                        self.work[dst] = frame.spectrum[src as usize] * self.response[dst];
                    }
                }
            }
            // Independent sideband: unpack LSB and USB into I and Q.  This is
            // the same operation as the `slave->isb` block in filter.c.
            if self.isb {
                for p in 1..n_out / 2 {
                    let dn = n_out - p;
                    let pos = self.work[p];
                    let neg = self.work[dn];
                    self.work[p] = pos + neg.conj();
                    self.work[dn] = neg - pos.conj();
                }
                self.work[0] = Complex32::new(0.0, 0.0);
            }
            // A complex output's DC bin is a genuine complex value: it is the
            // phasor of the signal sitting exactly on the tuning offset, and
            // the fine-tuning NCO rotates it afterwards.  filter.c only
            // zeroes the imaginary part of DC for REAL outputs, and the
            // unconditional `s_fdomain[(bins+1)/2] = 0` below is the Nyquist
            // bin for a complex output.  (Forcing DC real here used to erase
            // any channel tuned exactly to its carrier, e.g. the 19 kHz WFM
            // pilot when it landed in quadrature.)
            let nyq = (n_out + 1) / 2;
            if nyq < n_out {
                self.work[nyq] = Complex32::new(0.0, 0.0);
            }
        }
        self.plan.inverse(&mut self.work);
    }

    /// filter.c real->complex bin selection.  Real inputs carry Hermitian
    /// symmetry; the inverted case (negative shift) reads the negative half
    /// backwards and conjugates it.  Channels crossing input DC are blanked.
    fn select_real_bins(&mut self, frame: &InputFrame) {
        let n_out = self.out_points as i64;
        let n_in = frame.points as i64;
        let inverted = self.shift < 0;
        let lo = if inverted { 1 - n_in } else { 0 };
        let hi = if inverted { 1 } else { n_in };
        let mut wp = ((n_out + 1) / 2) as usize;
        if wp as i64 == n_out {
            wp = 0;
        }
        let mut q = self.shift as i64 - n_out / 2;
        let mut remaining = n_out as usize;
        while remaining > 0 {
            let mut count = ((n_out as usize - wp).min(remaining)) as i64;
            if q < lo {
                count = count.min(lo - q);
                for i in 0..count as usize {
                    self.work[(wp + i) % self.out_points] = Complex32::new(0.0, 0.0);
                }
            } else if q >= hi {
                for i in 0..count as usize {
                    self.work[(wp + i) % self.out_points] = Complex32::new(0.0, 0.0);
                }
            } else {
                count = count.min(hi - q);
                for i in 0..count as usize {
                    let dst = (wp + i) % self.out_points;
                    let v = if inverted {
                        frame.spectrum[(-q - i as i64) as usize].conj()
                    } else {
                        frame.spectrum[(q + i as i64) as usize]
                    };
                    self.work[dst] = v * self.response[dst];
                }
            }
            q += count;
            remaining -= count as usize;
            wp = (wp + count as usize) % self.out_points;
            if count == 0 {
                break;
            }
        }
    }

    /// `filter.c` REAL output bin selection.
    ///
    /// Only the non-negative half of the output spectrum is built — `N/2 + 1`
    /// bins — and it is then conjugated into the negative half.  FFTW's c2r
    /// transform does that mirroring implicitly; doing it explicitly keeps the
    /// same scaling with a normalised complex IFFT.
    ///
    /// The difference from taking `.re` of the complex path is exactly the
    /// mirror: the complex selector keeps a *single* sideband around the
    /// tuning offset, so its real part is half the real-filter amplitude
    /// (6 dB low for a real input).  The mirrored spectrum reconstructs both
    /// sidebands, yielding `sqrt(2)` times the input tone amplitude — the
    /// same level as `set_filter()`'s +3 dB real-input correction produces in
    /// C, and the level `wfm.c` expects from `mono.output.r`.
    fn select_real_output(&mut self, frame: &InputFrame) {
        let n_out = self.out_points;
        let n_in = frame.points;
        let s_bins = n_out / 2 + 1;
        if self.input_real {
            // REAL -> REAL (wfm.c L+R): the master is an r2c spectrum, so
            // only bins 0..N/2 exist and the shift never wraps or conjugates.
            let m_bins = n_in / 2 + 1;
            for v in &mut self.work[..s_bins] {
                *v = Complex32::new(0.0, 0.0);
            }
            let shift = self.shift as i64;
            let first = (-shift).clamp(0, s_bins as i64);
            let last = (m_bins as i64 - shift).max(first).clamp(0, s_bins as i64);
            for si in first..last {
                self.work[si as usize] =
                    frame.spectrum[(si + shift) as usize] * self.response[si as usize];
            }
        } else {
            // COMPLEX -> REAL: fold the input bins at +/-f around DC.  The 0.5
            // compensates the mirroring below, exactly as filter.c.
            let lo = -(n_in as i64 / 2);
            let hi = lo + n_in as i64;
            let shift = self.shift as i64;
            for si in 0..s_bins as i64 {
                let positive = shift + si;
                let negative = shift - si;
                let mut v = Complex32::new(0.0, 0.0);
                if positive >= lo && positive < hi {
                    let rp = if positive < 0 {
                        positive + n_in as i64
                    } else {
                        positive
                    };
                    v += frame.spectrum[rp as usize];
                }
                if negative >= lo && negative < hi {
                    let rn = if negative < 0 {
                        negative + n_in as i64
                    } else {
                        negative
                    };
                    v += frame.spectrum[rn as usize].conj();
                }
                self.work[si as usize] = v * 0.5 * self.response[si as usize];
            }
        }
        // Self-conjugate bins must be real (filter.c zeroes their imaginary
        // part for REAL output).
        self.work[0].im = 0.0;
        if n_out % 2 == 0 {
            self.work[s_bins - 1].im = 0.0;
        }
        // Mirror onto the negative frequencies: this is the c2r step.
        for k in 1..(n_out + 1) / 2 {
            self.work[n_out - k] = self.work[k].conj();
        }
        // NOTE: filter.c also unconditionally zeroes bin (s_bins+1)/2 after
        // the isb block; for a REAL output that lands in the passband (12 kHz
        // for a 48 kHz audio filter) and looks accidental ("?necessary?" in
        // the source), so it is deliberately not reproduced here.
    }

    /// Apply the fine-tuning NCO and per-block phase correction, matching
    /// `mixdown(output, olen, fine_phase, increment)` in radio.c.
    fn mix_fine_tuning(&mut self, output: &mut [Complex32]) {
        let samptime = 1.0 / self.out_rate;
        let slope = self.fine_slope * samptime * samptime; // turns/sample^2
        let chirp = set_nco(-slope);
        let mut increment = set_nco(-(self.fine_offset * samptime + 0.5 * slope));
        self.fine_phase = self.fine_phase.wrapping_add(self.phase_adjust);
        let mut phase = self.fine_phase;
        for s in output.iter_mut() {
            *s *= nco(phase);
            phase = phase.wrapping_add(increment);
            increment = increment.wrapping_add(chirp);
        }
        self.fine_phase = phase;
    }

    /// Set the linear sweep rate used for the intra-block NCO chirp.
    pub fn set_sweep_rate(&mut self, hz_per_sec: f64) {
        self.fine_slope = hz_per_sec;
    }

    /// Set the tuning offset in bins and the residual offset in Hz.
    pub fn set_tuning(&mut self, shift: i32, fine_offset_hz: f64) {
        if shift != self.bin_shift {
            // Equation (12) in Renfors/Yli-Kaakinen/Harris: correct the block
            // phase when the bin shift is not an exact multiple of Overlap.
            let overlap = self.overlap.max(2) as i32;
            let r = shift.rem_euclid(overlap) as u128;
            self.phase_adjust = ((r << 64) / overlap as u128) as u64;
            let delta = self.bin_shift.wrapping_sub(shift);
            let r = if self.bin_shift == i32::MIN {
                0
            } else {
                delta.rem_euclid((2 * overlap) as i32) as u128
            };
            let adjustment = ((r << 64) / (2 * overlap) as u128) as u64;
            self.fine_phase = self.fine_phase.wrapping_add(adjustment);
            self.bin_shift = shift;
        }
        self.shift = shift;
        self.fine_offset = fine_offset_hz;
    }

    /// Compute the integer bin shift and residual for a target frequency.
    pub fn compute_tuning(
        input_points: usize,
        input_rate: f64,
        freq_hz: f64,
    ) -> Option<(i32, f64)> {
        if input_rate <= 0.0 || !freq_hz.is_finite() {
            return None;
        }
        let hz_per_bin = input_rate / input_points as f64;
        let r = (freq_hz / hz_per_bin).round_ties_even();
        if r.abs() >= input_points as f64 / 2.0 {
            return None;
        }
        Some((r as i32, freq_hz - r * hz_per_bin))
    }

    pub fn response(&self) -> &[Complex32] {
        &self.response
    }
}

#[inline]
fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        let a = std::f32::consts::PI * x;
        a.sin() / a
    }
}

#[inline]
fn sinc_f32(x: f32) -> f32 {
    sinc(x)
}

/// Convenience window maker for spectrum analysis.
pub fn analysis_window(kind: WindowType, n: usize, shape: f32) -> Vec<f32> {
    // `window::make_window` is re-exported here to keep demod code tidy.
    crate::dsp::window::make_window(kind, n, shape)
}

/// Apply a window in place.
pub fn apply_window(buffer: &mut [Complex32], window: &[f32]) {
    for (s, w) in buffer.iter_mut().zip(window) {
        *s *= *w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_filter_passes_tone_at_center() {
        let fs = 480_000.0;
        let l = 9600; // 20 ms
        let mut input = FilterInput::new(l, fs, 5);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_filter(-5000.0, 5000.0, 11.0);
        out.set_tuning(0, 0.0);
        // 3 kHz tone at the input rate.
        let n = l * 20;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 3000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        let frames = input.push(&samples);
        let mut total = Complex32::new(0.0, 0.0);
        let mut count = 0usize;
        for (fi, f) in frames.iter().enumerate() {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            if fi > 5 {
                total += o.iter().sum::<Complex32>();
                count += o.len();
            }
        }
        let amp = total.norm() / count.max(1) as f32;
        // Integer numbers of cycles cancel in a simple sum; use RMS instead.
        let _ = amp;
        let mut rms = 0.0f32;
        let mut rms_n = 0usize;
        for (fi, f) in frames.iter().enumerate().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            rms += o.iter().map(|z| z.norm_sqr()).sum::<f32>();
            rms_n += o.len();
            let _ = fi;
        }
        let rms = (rms / rms_n.max(1) as f32).sqrt();
        assert!(rms > 0.5, "rms={rms}");
    }

    #[test]
    fn input_geometry_matches_c() {
        // L = 2.4 MHz * 20 ms = 48000, Overlap 5 => M = 12001, N = 60000.
        let input = FilterInput::new(48_000, 2_400_000.0, 5);
        assert_eq!(input.block_len, 48_000);
        assert_eq!(input.impulse_len, 12_001);
        assert_eq!(input.points, 60_000);
        let spec = input.spec();
        // Every rounded output rate is an exact integer number of bins,
        // which is what makes the FFT-bank decimation work.
        assert_eq!(spec.output_points(240), Some(300)); // 12 kHz
        assert_eq!(spec.output_points(480), Some(600)); // 24 kHz
        assert_eq!(spec.output_points(960), Some(1200)); // 48 kHz
        assert_eq!(spec.output_points(5120), Some(6400)); // 256 kHz
    }

    #[test]
    fn real_input_gets_the_three_db_correction() {
        let fs = 480_000.0;
        let l = 9600;
        let n = l * 10;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 3000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos(), 0.0) // real tone, Q = 0
            })
            .collect();
        let measure = |real: bool| {
            let mut input = FilterInput::new(l, fs, 5);
            input.set_real_input(real);
            let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
            out.set_filter(-5000.0, 5000.0, 11.0);
            out.set_tuning(0, 0.0);
            let frames = input.push(&samples);
            let mut power = 0.0f32;
            let mut count = 0usize;
            for f in frames.iter().skip(3) {
                let mut o = Vec::new();
                out.process_into(f, &mut o);
                power += o.iter().map(|z| z.norm_sqr()).sum::<f32>();
                count += o.len();
            }
            (power / count.max(1) as f32).sqrt()
        };
        let complex = measure(false);
        let real = measure(true);
        // A real front end selects one Hermitian half and applies +3 dB; the
        // complex reference here sees both halves, so total power matches.
        assert!(
            (real / complex - 1.0).abs() < 0.02,
            "ratio={}",
            real / complex
        );
    }

    #[test]
    fn offset_tone_is_shifted_to_dc() {
        let fs = 480_000.0;
        let l = 9600;
        let mut input = FilterInput::new(l, fs, 5);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_filter(-5000.0, 5000.0, 11.0);
        let (shift, fine) = FilterOutput::compute_tuning(input.points, fs, 30_000.0).unwrap();
        out.set_tuning(shift, fine);
        let n = l * 20;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 30_000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        let frames = input.push(&samples);
        let mut rms = 0.0f32;
        let mut count = 0usize;
        for f in frames.iter().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            rms += o.iter().map(|z| z.norm_sqr()).sum::<f32>();
            count += o.len();
        }
        let rms = (rms / count.max(1) as f32).sqrt();
        assert!(rms > 0.5, "rms={rms}");
    }

    #[test]
    fn tuning_math() {
        let (shift, rem) = FilterOutput::compute_tuning(60000, 2_400_000.0, 100_500.0).unwrap();
        assert_eq!(shift, 2512);
        // 2512 bins * 40 Hz = 100480, remainder 20 Hz
        assert!((rem - 20.0).abs() < 1.0);
    }

    /// The channel filter has unity gain: a full-scale complex tone at the
    /// tuned frequency comes out at unit amplitude (0 dBFS), as in `set_filter()`
    /// where the window gain, the FFT sizes and the 1/N IFFT scaling cancel.
    #[test]
    fn channel_filter_has_unity_gain() {
        let fs = 480_000.0;
        let l = 9600;
        let amp = 1.0f32;
        let freq = 30_000.0f32;
        let mut input = FilterInput::new(l, fs, 5);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_filter(-5000.0, 5000.0, 11.0);
        let (shift, fine) = FilterOutput::compute_tuning(input.points, fs, freq as f64).unwrap();
        out.set_tuning(shift, fine);
        let n = l * 20;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * freq * i as f32 / fs as f32;
                Complex32::new(a.cos(), a.sin()) * amp
            })
            .collect();
        let frames = input.push(&samples);
        let mut power = 0.0f32;
        let mut count = 0usize;
        for f in frames.iter().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            power += o.iter().map(|z| z.norm_sqr()).sum::<f32>();
            count += o.len();
        }
        let rms = (power / count.max(1) as f32).sqrt();
        assert!(
            (rms / amp - 1.0).abs() < 0.05,
            "rms={rms} for a unit tone (expected 1.0)"
        );
    }

    /// Fine tuning is applied by the output NCO, so a tone offset by a few Hz
    /// inside the passband lands at that offset in the output, with no sign
    /// inversion or 2x frequency error.    #[test]
    fn fine_tuning_sign_and_frequency() {
        let fs = 480_000.0;
        let l = 9600;
        let mut input = FilterInput::new(l, fs, 5);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_filter(-5000.0, 5000.0, 11.0);
        // Tuned 20 Hz below the tone: the output must be a +20 Hz tone.
        let freq = 30_000.0f32;
        let (shift, fine) = FilterOutput::compute_tuning(input.points, fs, 29_980.0).unwrap();
        out.set_tuning(shift, fine);
        let n = l * 40;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * freq * i as f32 / fs as f32;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        let frames = input.push(&samples);
        // Phase advance per output sample, measured by correlating with a
        // +20 Hz reference.
        let mut acc = Complex32::new(0.0, 0.0);
        let mut count = 0usize;
        for f in frames.iter().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            for (i, z) in o.iter().enumerate() {
                let t = (count + i) as f32 / 48_000.0;
                let a = -std::f32::consts::TAU * 20.0 * t;
                acc += z * Complex32::new(a.cos(), a.sin());
            }
            count += o.len();
        }
        let mag = acc.norm() / count.max(1) as f32;
        assert!(mag > 0.9, "tone did not land at +20 Hz (mag={mag})");
    }

    /// Kaiser-windowed channel filter stopband: a tone 15 kHz outside a
    /// +/-5 kHz channel must be suppressed hard (C designs ~100 dB sidelobes).
    #[test]
    fn channel_filter_rejects_out_of_band_tone() {
        let fs = 480_000.0;
        let l = 9600;
        let mut input = FilterInput::new(l, fs, 5);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_filter(-5000.0, 5000.0, 11.0);
        let (shift, fine) = FilterOutput::compute_tuning(input.points, fs, 0.0).unwrap();
        out.set_tuning(shift, fine);
        let n = l * 20;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 20_000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        let frames = input.push(&samples);
        let mut power = 0.0f32;
        let mut peak = 0.0f32;
        let mut count = 0usize;
        for f in frames.iter().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            power += o.iter().map(|z| z.norm_sqr()).sum::<f32>();
            peak = o.iter().map(|z| z.norm()).fold(peak, f32::max);
            count += o.len();
        }
        let rms = (power / count.max(1) as f32).sqrt();
        let db = 20.0 * rms.max(1e-12).log10();
        assert!(db < -60.0, "stopband leakage {db:.1} dB (peak {peak})");
    }

    /// A real-output filter reproduces `filter.c`'s REAL -> REAL c2r path:
    /// a real input tone of amplitude A leaves the filter at `sqrt(2) * A`.
    /// Taking `.re` of the complex path (the old WFM mono behaviour) only
    /// keeps one sideband and gives `A / sqrt(2)`, so the real path is exactly
    /// 2x (6 dB) higher for the same input.
    #[test]
    fn real_output_is_six_db_above_the_complex_real_part() {
        let fs = 480_000.0;
        let l = 9600;
        let amp = 1.0f32;
        // Tuned to 30 kHz, a 40 kHz input tone lands at +10 kHz in the
        // 50 Hz..15 kHz L+R passband.
        let n = l * 20;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 40_000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos() * amp, 0.0) // real front end, Q = 0
            })
            .collect();
        let measure = |real_output: bool| -> (f32, f32) {
            let mut input = FilterInput::new(l, fs, 5);
            input.set_real_input(true);
            let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
            out.set_output_real(real_output);
            out.set_filter(50.0, 15_000.0, 11.0);
            let (shift, fine) = FilterOutput::compute_tuning(input.points, fs, 30_000.0).unwrap();
            out.set_tuning(shift, fine);
            let frames = input.push(&samples);
            let mut max_re = 0.0f32;
            let mut max_im = 0.0f32;
            for f in frames.iter().skip(5) {
                let mut o = Vec::new();
                out.process_into(f, &mut o);
                for z in o {
                    max_re = max_re.max(z.re.abs());
                    max_im = max_im.max(z.im.abs());
                }
            }
            (max_re, max_im)
        };
        let (real_re, real_im) = measure(true);
        let (complex_re, _) = measure(false);
        assert!(
            (real_re / (std::f32::consts::SQRT_2 * amp) - 1.0).abs() < 0.05,
            "real output peak {real_re} (expected sqrt(2) = {})",
            std::f32::consts::SQRT_2
        );
        assert!(
            (real_re / complex_re - 2.0).abs() < 0.05,
            "real output {real_re} vs complex .re {complex_re}: expected 2x"
        );
        assert!(
            real_im < 1e-3,
            "real output must have no imaginary component, got {real_im}"
        );
    }

    /// COMPLEX -> REAL output (filter.c's other c2r branch) keeps unity gain:
    /// the 0.5 fold of the +/- input bins is undone by the Hermitian mirror.
    #[test]
    fn complex_input_real_output_has_unity_gain() {
        let fs = 480_000.0;
        let l = 9600;
        let amp = 1.0f32;
        let n = l * 20;
        // Complex (analytic) tone at 40 kHz; tuned to 30 kHz it lands at
        // +10 kHz in the passband.
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 40_000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos(), a.sin()) * amp
            })
            .collect();
        let mut input = FilterInput::new(l, fs, 5);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_output_real(true);
        out.set_filter(50.0, 15_000.0, 11.0);
        let (shift, fine) = FilterOutput::compute_tuning(input.points, fs, 30_000.0).unwrap();
        out.set_tuning(shift, fine);
        let frames = input.push(&samples);
        let mut max_re = 0.0f32;
        for f in frames.iter().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            for z in o {
                max_re = max_re.max(z.re.abs());
            }
        }
        assert!(
            (max_re / amp - 1.0).abs() < 0.05,
            "real output peak {max_re} for a unit complex tone (expected 1.0)"
        );
    }

    /// Real output ignores the fine-tuning NCO (filter.c never fine-tunes a
    /// REAL filter), so a residual offset must not rotate into Q.
    #[test]
    fn real_output_stays_real_with_a_residual_offset() {
        let fs = 480_000.0;
        let l = 9600;
        let n = l * 10;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 40_000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos(), 0.0)
            })
            .collect();
        let mut input = FilterInput::new(l, fs, 5);
        input.set_real_input(true);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_output_real(true);
        out.set_filter(50.0, 15_000.0, 11.0);
        // 50 Hz below the tone: a nonzero residual fine offset.
        let (shift, fine) = FilterOutput::compute_tuning(input.points, fs, 29_950.0).unwrap();
        out.set_tuning(shift, fine);
        assert!(fine.abs() > 1.0);
        let frames = input.push(&samples);
        let mut max_im = 0.0f32;
        for f in frames.iter().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            for z in o {
                max_im = max_im.max(z.im.abs());
            }
        }
        assert!(max_im < 1e-3, "residual offset leaked into Q: {max_im}");
    }

    /// WFM pilot geometry: real input, complex output, 19 kHz tone shifted to
    /// DC by a 256 kHz / 48 kHz FFT bank (N_out = 1920).  Both carrier phases
    /// must survive, because a complex output's DC bin is a phasor: zeroing
    /// its imaginary part (as the old code did) drops any channel whose
    /// target lands in quadrature.
    #[test]
    fn real_input_complex_output_passes_the_pilot() {
        let fs = 256_000.0;
        let l = 5120;
        for phase in [0.0f32, std::f32::consts::FRAC_PI_2] {
            let mut input = FilterInput::new(l, fs, 2);
            input.set_real_input(true);
            let spec = input.spec();
            assert_eq!(spec.points, 10_240);
            let mut out = FilterOutput::with_len(spec, 960, 1920, 48_000.0);
            out.set_filter(-50.0, 50.0, 11.0);
            let (shift, fine) = FilterOutput::compute_tuning(spec.points, fs, 19_000.0).unwrap();
            assert_eq!(shift, 760);
            out.set_tuning(shift, fine);
            let n = l * 8;
            let samples: Vec<Complex32> = (0..n)
                .map(|i| {
                    let a =
                        std::f32::consts::TAU * 19_000.0 * i as f32 / fs as f32 + phase;
                    Complex32::new(0.0527 * a.cos(), 0.0)
                })
                .collect();
            let frames = input.push(&samples);
            let mut peak = 0.0f32;
            for f in frames.iter().skip(1) {
                let mut o = Vec::new();
                out.process_into(f, &mut o);
                peak = o.iter().map(|z| z.norm()).fold(peak, f32::max);
            }
            assert!(
                peak > 0.03,
                "pilot filter output peak {peak} (phase {phase})"
            );
        }
    }
}
