//! Bit buffer and OOK pulse slicers.
//!
//! This is the part of rtl_433 that sits between the pulse detector and the
//! device decoders. A pulse train is sliced into rows of bits according to the
//! protocol's line code (PPM, PWM, NRZ/RZ, Manchester), and each row is handed to
//! the decoders as bytes.
//!
//! The representation is a row of bytes plus a bit length rather than a fixed
//! 50×128 buffer: a burst only produces a handful of rows and the exact length
//! is what the device decoders check.

/// One row of bits, MSB first, with the active bit length.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BitRow {
    pub bytes: Vec<u8>,
    pub bits: usize,
}

impl BitRow {
    pub fn new() -> BitRow {
        BitRow {
            bytes: Vec::new(),
            bits: 0,
        }
    }

    pub fn push_bit(&mut self, bit: u8) {
        if self.bits % 8 == 0 {
            self.bytes.push(0);
        }
        if bit != 0 {
            let byte = self.bits / 8;
            self.bytes[byte] |= 0x80 >> (self.bits % 8);
        }
        self.bits += 1;
    }

    #[allow(dead_code)]
    pub fn push_bits(&mut self, value: u32, count: u32) {
        for i in (0..count).rev() {
            self.push_bit(((value >> i) & 1) as u8);
        }
    }

    pub fn get_bit(&self, bit: usize) -> u8 {
        if bit >= self.bits {
            return 0;
        }
        (self.bytes[bit / 8] >> (7 - bit % 8)) & 1
    }

    /// Extract `len` bits starting at `start`, MSB first, zero padded.
    pub fn extract(&self, start: usize, len: usize) -> Vec<u8> {
        let n = len.div_ceil(8);
        let mut out = vec![0u8; n];
        for i in 0..len {
            let b = self.get_bit(start + i);
            if b != 0 {
                out[i / 8] |= 0x80 >> (i % 8);
            }
        }
        out
    }

    pub fn find_pattern(&self, pattern: &[u8], pattern_bits: usize) -> Option<usize> {
        if pattern_bits == 0 || self.bits < pattern_bits {
            return None;
        }
        for at in 0..=self.bits - pattern_bits {
            if self.pattern_at(pattern, pattern_bits, at) {
                return Some(at);
            }
        }
        None
    }

    pub fn pattern_at(&self, pattern: &[u8], pattern_bits: usize, at: usize) -> bool {
        for i in 0..pattern_bits {
            let want = (pattern[i / 8] >> (7 - i % 8)) & 1;
            if self.get_bit(at + i) != want {
                return false;
            }
        }
        true
    }

    pub fn invert(&mut self) {
        for b in self.bytes.iter_mut() {
            *b = !*b;
        }
        let rem = self.bits % 8;
        if rem != 0 {
            if let Some(last) = self.bytes.last_mut() {
                *last &= 0xFF << (8 - rem);
            }
        }
    }
}

/// A set of rows produced by one slicer pass over one burst.
#[derive(Debug, Clone, Default)]
pub struct BitBuffer {
    pub rows: Vec<BitRow>,
}

impl BitBuffer {
    pub fn new() -> BitBuffer {
        BitBuffer { rows: Vec::new() }
    }

    pub fn add_row(&mut self) {
        if self.rows.last().is_none_or(|r| r.bits == 0) {
            if self.rows.is_empty() {
                self.rows.push(BitRow::new());
            }
            return;
        }
        self.rows.push(BitRow::new());
    }

    pub fn add_bit(&mut self, bit: u8) {
        if self.rows.is_empty() {
            self.rows.push(BitRow::new());
        }
        if let Some(row) = self.rows.last_mut() {
            row.push_bit(bit);
        }
    }

    pub fn last_bits(&self) -> usize {
        self.rows.last().map_or(0, |r| r.bits)
    }

    /// Find the row repeated at least `min_repeats` times with at least
    /// `min_bits`. Mirrors `bitbuffer_find_repeated_row`.
    pub fn find_repeated_row(&self, min_repeats: usize, min_bits: usize) -> Option<usize> {
        for (i, row) in self.rows.iter().enumerate() {
            if row.bits < min_bits {
                continue;
            }
            let count = self
                .rows
                .iter()
                .filter(|other| {
                    other.bits >= min_bits && rows_match(row, other, min_bits.max(row.bits))
                })
                .count();
            if count >= min_repeats {
                return Some(i);
            }
        }
        None
    }
}

fn rows_match(a: &BitRow, b: &BitRow, bits: usize) -> bool {
    if a.bits < bits || b.bits < bits {
        return false;
    }
    let full = bits / 8;
    let rem = bits % 8;
    if a.bytes[..full] != b.bytes[..full] {
        return false;
    }
    rem == 0
        || (a.get_bit(full * 8) == b.get_bit(full * 8)
            && (rem == 1 || a.extract(full * 8, rem) == b.extract(full * 8, rem)))
}

/// One pulse and the gap that follows it, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pulse {
    pub high_us: f32,
    pub low_us: f32,
}

/// The line code a protocol uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OokCoding {
    /// Pulse-position: fixed pulse, a short gap is 0 and a long gap is 1.
    Ppm,
    /// Pulse-width: a short pulse is 1 and a long pulse is 0.
    Pwm,
    /// Non-return-to-zero / return-to-zero: pulse is 1, gap is 0.
    Pcm,
    /// rtl_433's `OOK_PULSE_MANCHESTER_ZEROBIT`, used by Oregon v2.1.
    ManchesterZerobit,
    /// Differential Manchester coding (`OOK_PULSE_DMC`).
    Dmc,
    /// Pulse-width coded, raw pulse/gap widths (`OOK_PULSE_PIWM_RAW`).
    #[allow(dead_code)]
    PiwmRaw,
    /// Pulse-width coded, DC-balanced (`OOK_PULSE_PIWM_DC`).
    PiwmDc,
    /// Non-return-to-zero space coding (`OOK_PULSE_NRZS`).
    Nrzs,
    /// Oregon Scientific v1 (`OOK_PULSE_PWM_OSV1`).
    Osv1,
    /// Return-to-zero inverted (`OOK_PULSE_RZI`).
    Rzi,
}

/// Timing for one OOK protocol, all in microseconds.
#[derive(Debug, Clone, Copy)]
pub struct OokSpec {
    pub short_us: f32,
    pub long_us: f32,
    pub sync_us: f32,
    pub gap_limit_us: f32,
    pub reset_limit_us: f32,
    pub tolerance_us: f32,
    pub coding: OokCoding,
}

impl OokSpec {
    /// PPM: `short` and `long` are gaps. `sync` and `gap` are optional.
    pub const fn ppm(short: f32, long: f32, gap: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: long,
            sync_us: 0.0,
            gap_limit_us: gap,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::Ppm,
        }
    }

    /// PWM: `short` and `long` are pulse widths.
    pub const fn pwm(short: f32, long: f32, gap: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: long,
            sync_us: 0.0,
            gap_limit_us: gap,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::Pwm,
        }
    }

    pub const fn pcm(bit_us: f32, gap: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: bit_us,
            long_us: bit_us,
            sync_us: 0.0,
            gap_limit_us: gap,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::Pcm,
        }
    }

    pub const fn manchester(short: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: 0.0,
            sync_us: 0.0,
            gap_limit_us: 0.0,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::ManchesterZerobit,
        }
    }

    pub const fn dmc(short: f32, long: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: long,
            sync_us: 0.0,
            gap_limit_us: 0.0,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::Dmc,
        }
    }

    #[allow(dead_code)]
    pub const fn piwm_raw(short: f32, long: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: long,
            sync_us: 0.0,
            gap_limit_us: 0.0,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::PiwmRaw,
        }
    }

    pub const fn piwm_dc(short: f32, long: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: long,
            sync_us: 0.0,
            gap_limit_us: 0.0,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::PiwmDc,
        }
    }

    pub const fn nrzs(short: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: 0.0,
            sync_us: 0.0,
            gap_limit_us: 0.0,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::Nrzs,
        }
    }

    pub const fn osv1(short: f32, long: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: long,
            sync_us: 0.0,
            gap_limit_us: 0.0,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::Osv1,
        }
    }

    pub const fn rzi(short: f32, long: f32, reset: f32) -> OokSpec {
        OokSpec {
            short_us: short,
            long_us: long,
            sync_us: 0.0,
            gap_limit_us: 0.0,
            reset_limit_us: reset,
            tolerance_us: 0.0,
            coding: OokCoding::Rzi,
        }
    }
}

fn in_range(v: f32, lo: f32, hi: f32) -> bool {
    v > lo && v < hi
}

fn bounds(spec: &OokSpec) -> (f32, f32, f32, f32, f32, f32, f32, f32) {
    let mut tol = spec.tolerance_us;
    if tol <= 0.0 {
        tol = (spec.short_us + spec.long_us) * 0.25;
    }
    let zero_l = spec.short_us - tol;
    let zero_u = spec.short_us + tol;
    let one_l = spec.long_us - tol;
    let one_u = spec.long_us + tol;
    let sync_l = spec.sync_us - tol;
    let sync_u = spec.sync_us + tol;
    (zero_l, zero_u, one_l, one_u, sync_l, sync_u, tol, 0.0)
}

/// Slice a pulse train with one protocol's line code.
pub fn slice(pulses: &[Pulse], spec: &OokSpec) -> BitBuffer {
    let mut bits = BitBuffer::new();
    if pulses.is_empty() {
        return bits;
    }
    match spec.coding {
        OokCoding::Ppm => slice_ppm(pulses, spec, &mut bits),
        OokCoding::Pwm => slice_pwm(pulses, spec, &mut bits),
        OokCoding::Pcm => slice_pcm(pulses, spec, &mut bits),
        OokCoding::ManchesterZerobit => slice_manchester(pulses, spec, &mut bits),
        OokCoding::Dmc => slice_dmc(pulses, spec, &mut bits),
        OokCoding::PiwmRaw => slice_piwm_raw(pulses, spec, &mut bits),
        OokCoding::PiwmDc => slice_piwm_dc(pulses, spec, &mut bits),
        OokCoding::Nrzs => slice_nrzs(pulses, spec, &mut bits),
        OokCoding::Osv1 => slice_osv1(pulses, spec, &mut bits),
        OokCoding::Rzi => slice_rzi(pulses, spec, &mut bits),
    }
    // Drop empty trailing rows: a final reset gap opens one and nothing follows.
    while bits.rows.len() > 1 && bits.rows.last().is_some_and(|r| r.bits == 0) {
        bits.rows.pop();
    }
    bits
}

fn slice_ppm(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let (zero_l, zero_u, one_l, one_u, sync_l, sync_u, _, _) = bounds(spec);
    for (n, p) in pulses.iter().enumerate() {
        let gap = p.low_us;
        if in_range(gap, zero_l, zero_u) {
            bits.add_bit(0);
        } else if in_range(gap, one_l, one_u) {
            bits.add_bit(1);
        } else if spec.sync_us > 0.0 && in_range(gap, sync_l, sync_u) {
            bits.add_row();
        } else if gap < spec.reset_limit_us {
            bits.add_row();
        }
        if (n == pulses.len() - 1 || gap >= spec.reset_limit_us) && bits.last_bits() > 0 {
            // End of row; the caller reads every non-empty row.
            bits.add_row();
        }
    }
}

fn slice_pwm(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let (one_l, one_u, zero_l, zero_u, sync_l, sync_u, _, _) = bounds(spec);
    for (n, p) in pulses.iter().enumerate() {
        let width = p.high_us;
        let gap = p.low_us;
        if in_range(width, one_l, one_u) {
            bits.add_bit(1);
        } else if in_range(width, zero_l, zero_u) {
            bits.add_bit(0);
        } else if spec.sync_us > 0.0 && in_range(width, sync_l, sync_u) {
            bits.add_row();
        } else if width <= one_l {
            // Spurious short pulse; ignore it.
        } else {
            bits.add_row();
        }

        if (n == pulses.len() - 1 || gap >= spec.reset_limit_us) && bits.last_bits() > 0 {
            bits.add_row();
        } else if spec.gap_limit_us > 0.0 && gap > spec.gap_limit_us && bits.last_bits() > 0 {
            bits.add_row();
        }
    }
}

const MAX_ZEROS: usize = 64;

fn slice_pcm(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let short = spec.short_us.max(1.0);
    let long = spec.long_us.max(1.0);
    let max_zeros = if spec.gap_limit_us > 0.0 {
        (spec.gap_limit_us / long) as usize
    } else {
        MAX_ZEROS
    };
    for (n, p) in pulses.iter().enumerate() {
        let highs = (p.high_us / short + 0.5) as usize;
        let lows = ((p.low_us + short - long) / long + 0.5).max(0.0) as usize;
        for _ in 0..highs.min(MAX_ZEROS) {
            bits.add_bit(1);
        }
        for _ in 0..lows.min(max_zeros.max(1)) {
            bits.add_bit(0);
        }
        if short == long && (p.high_us - short).abs() > short * 0.5 {
            // Invalid pulse in an RZ stream ends the row.
            bits.add_row();
        } else if (n == pulses.len() - 1 || p.low_us >= spec.reset_limit_us) && bits.last_bits() > 0
        {
            bits.add_row();
        } else if spec.gap_limit_us > 0.0 && p.low_us > spec.gap_limit_us && bits.last_bits() > 0 {
            bits.add_row();
        }
    }
}

fn slice_manchester(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let short = spec.short_us.max(1.0);
    let tol = if spec.tolerance_us > 0.0 {
        spec.tolerance_us
    } else {
        short * 0.25
    };
    let mut time_since_last = 0.0f32;
    bits.add_bit(0);
    for (n, p) in pulses.iter().enumerate() {
        let width = p.high_us;
        let gap = p.low_us;
        if width < short - tol
            || width > short * 2.0 + tol
            || gap < short - tol
            || gap > short * 2.0 + tol
        {
            if width > short * 1.5 && width <= short * 2.0 + tol {
                bits.add_bit(1);
            }
            bits.add_row();
            bits.add_bit(0);
            time_since_last = 0.0;
        } else if width + time_since_last > short * 1.5 {
            bits.add_bit(1);
            time_since_last = 0.0;
        } else {
            time_since_last += width;
        }

        if (n == pulses.len() - 1 || gap > spec.reset_limit_us) && bits.last_bits() > 0 {
            bits.add_row();
            bits.add_bit(0);
            time_since_last = 0.0;
        } else if gap + time_since_last > short * 1.5 {
            bits.add_bit(0);
            time_since_last = 0.0;
        } else {
            time_since_last += gap;
        }
    }
}

fn default_tolerance(spec: &OokSpec) -> f32 {
    if spec.tolerance_us > 0.0 {
        spec.tolerance_us
    } else {
        spec.long_us.max(spec.short_us) * 0.25
    }
}

fn pulse_symbol(pulses: &[Pulse], n: usize) -> f32 {
    let p = &pulses[n / 2];
    if n % 2 == 0 {
        p.high_us
    } else {
        p.low_us
    }
}

/// Differential Manchester (`OOK_PULSE_DMC`).
fn slice_dmc(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let tol = default_tolerance(spec);
    let short = spec.short_us;
    let long = spec.long_us;
    let reset = spec.reset_limit_us;
    let symbols = pulses.len() * 2;
    let mut n = 0usize;
    while n < symbols {
        let mut sym = pulse_symbol(pulses, n);
        if (sym - short).abs() < tol {
            bits.add_bit(1);
            n += 1;
            if n < symbols {
                sym = pulse_symbol(pulses, n);
                if (sym - short).abs() > tol {
                    if sym >= reset - tol {
                        n = n.saturating_sub(1);
                    } else if bits.last_bits() > 0 {
                        bits.add_row();
                    }
                }
            }
        } else if (sym - long).abs() < tol {
            bits.add_bit(0);
        } else if sym >= reset - tol && bits.last_bits() > 0 {
            bits.add_row();
        }
        n += 1;
    }
    if bits.last_bits() > 0 {
        bits.add_row();
    }
}

/// Raw pulse-width coding (`OOK_PULSE_PIWM_RAW`).
fn slice_piwm_raw(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let tol = default_tolerance(spec);
    let short = spec.short_us.max(1.0);
    let long = spec.long_us.max(1.0);
    let reset = spec.reset_limit_us;
    let symbols = pulses.len() * 2;
    for n in 0..symbols {
        let sym = pulse_symbol(pulses, n);
        let w = (sym / short + 0.5) as i32;
        if sym > long {
            bits.add_row();
        } else if (sym - w as f32 * short).abs() < tol {
            for _ in 0..w.max(0) {
                bits.add_bit(1 - (n % 2) as u8);
            }
        } else if sym < reset && bits.last_bits() > 0 {
            bits.add_row();
        }
        if (n == symbols - 1 || sym > reset) && bits.last_bits() > 0 {
            bits.add_row();
        }
    }
}

/// DC-balanced pulse-width coding (`OOK_PULSE_PIWM_DC`).
fn slice_piwm_dc(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let tol = default_tolerance(spec);
    let short = spec.short_us;
    let long = spec.long_us;
    let reset = spec.reset_limit_us;
    let symbols = pulses.len() * 2;
    for n in 0..symbols {
        let sym = pulse_symbol(pulses, n);
        if (sym - short).abs() < tol {
            bits.add_bit(1);
        } else if (sym - long).abs() < tol {
            bits.add_bit(0);
        } else if sym < reset && bits.last_bits() > 0 {
            bits.add_row();
        }
        if (n == symbols - 1 || sym > reset) && bits.last_bits() > 0 {
            bits.add_row();
        }
    }
}

/// Non-return-to-zero space (`OOK_PULSE_NRZS`).
fn slice_nrzs(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let limit = spec.short_us.max(1.0);
    for (n, p) in pulses.iter().enumerate() {
        if p.high_us > limit {
            let ones = (p.high_us / limit) as usize;
            for _ in 0..ones {
                bits.add_bit(1);
            }
            bits.add_bit(0);
        } else if p.high_us < limit {
            bits.add_bit(0);
        }
        if n == pulses.len() - 1 || p.low_us >= spec.reset_limit_us {
            if bits.last_bits() > 0 {
                bits.add_row();
            }
        }
    }
}

/// Oregon Scientific v1 (`OOK_PULSE_PWM_OSV1`).
fn slice_osv1(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let short = spec.short_us.max(1.0);
    let _long = spec.long_us;
    let reset = spec.reset_limit_us;
    let half_min = short / 2.0;
    let half_max = short * 1.5;
    let sync_min = 2.0 * half_max;

    // A 12-pulse preamble followed by an out-of-time sync pulse.
    let mut preamble = 0usize;
    let mut n = 0usize;
    while n < pulses.len() {
        if pulses[n].high_us > half_min && pulses[n].low_us > half_min {
            preamble += 1;
            if pulses[n].low_us > half_max {
                break;
            }
        } else {
            return;
        }
        n += 1;
    }
    if preamble != 12 || n >= pulses.len() {
        return;
    }

    n += 1;
    let Some(sync) = pulses.get(n) else {
        return;
    };
    if sync.high_us < sync_min || sync.low_us < sync_min {
        return;
    }

    let mut manbit = 0i32;
    if sync.low_us > sync.high_us {
        manbit ^= 1;
        if manbit != 0 {
            bits.add_bit(0);
        }
    }

    for p in pulses.iter().skip(n + 1) {
        manbit ^= 1;
        if manbit != 0 {
            bits.add_bit(1);
        }
        if p.high_us > half_max {
            manbit ^= 1;
            if manbit != 0 {
                bits.add_bit(1);
            }
        }
        if p.low_us > reset && bits.last_bits() > 0 {
            bits.add_row();
            return;
        }
        manbit ^= 1;
        if manbit != 0 {
            bits.add_bit(0);
        }
        if p.low_us > half_max {
            manbit ^= 1;
            if manbit != 0 {
                bits.add_bit(0);
            }
        }
    }
    if bits.last_bits() > 0 {
        bits.add_row();
    }
}

/// Return-to-zero inverted (`OOK_PULSE_RZI`).
fn slice_rzi(pulses: &[Pulse], spec: &OokSpec, bits: &mut BitBuffer) {
    let short = spec.short_us;
    let long = spec.long_us;
    let reset = spec.reset_limit_us;
    let base = long - short;
    let mut at_start = true;
    for (n, p) in pulses.iter().enumerate() {
        let high = p.high_us;
        let mut ones = if at_start {
            ((high + long / 2.0) / long) as i32
        } else {
            ((high - base + long / 2.0) / long) as i32
        };
        at_start = false;
        if ones < 0 {
            ones = 0;
        }
        for _ in 0..ones {
            bits.add_bit(1);
        }
        if p.low_us > reset || n == pulses.len() - 1 {
            if bits.last_bits() > 0 {
                bits.add_row();
            }
            at_start = true;
            continue;
        }
        bits.add_bit(0);
    }
}

/// Manchester-decode a row: `10` is a one and `01` a zero, per IEEE 802.3.
pub fn manchester_decode(row: &BitRow, phase: usize, max_bits: usize) -> BitRow {
    let mut out = BitRow::new();
    let mut i = phase;
    while i + 1 < row.bits && out.bits < max_bits {
        let a = row.get_bit(i);
        let b = row.get_bit(i + 1);
        // A pair of equal chips is a violation; keep the first chip so bit
        // positions survive and let the frame checksum arbitrate.
        out.push_bit(if a == b { a } else { b });
        i += 2;
    }
    out
}

/// Differential Manchester, used by a few remotes.
#[allow(dead_code)]
pub fn differential_manchester_decode(row: &BitRow, phase: usize, max_bits: usize) -> BitRow {
    let mut out = BitRow::new();
    let mut i = phase;
    while i + 1 < row.bits && out.bits < max_bits {
        let a = row.get_bit(i);
        let b = row.get_bit(i + 1);
        out.push_bit(if a == b { 1 } else { 0 });
        i += 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ppm_short_gap_zero_long_gap_one() {
        let pulses = [
            Pulse {
                high_us: 500.0,
                low_us: 1000.0,
            },
            Pulse {
                high_us: 500.0,
                low_us: 2000.0,
            },
            Pulse {
                high_us: 500.0,
                low_us: 1000.0,
            },
            Pulse {
                high_us: 500.0,
                low_us: 2000.0,
            },
        ];
        let spec = OokSpec {
            tolerance_us: 250.0,
            ..OokSpec::ppm(1000.0, 2000.0, 3000.0, 5000.0)
        };
        let bb = slice(&pulses, &spec);
        assert_eq!(bb.rows.len(), 1);
        assert_eq!(bb.rows[0].bits, 4);
        assert_eq!(&bb.rows[0].bytes[..1], &[0b01010000]);
    }

    #[test]
    fn pwm_short_pulse_one_long_pulse_zero() {
        let pulses = [
            Pulse {
                high_us: 500.0,
                low_us: 1500.0,
            },
            Pulse {
                high_us: 1000.0,
                low_us: 1000.0,
            },
            Pulse {
                high_us: 500.0,
                low_us: 1500.0,
            },
            Pulse {
                high_us: 1000.0,
                low_us: 4000.0,
            },
        ];
        let spec = OokSpec {
            tolerance_us: 200.0,
            ..OokSpec::pwm(500.0, 1000.0, 0.0, 5000.0)
        };
        let bb = slice(&pulses, &spec);
        assert_eq!(bb.rows[0].bits, 4);
        assert_eq!(bb.rows[0].get_bit(0), 1);
        assert_eq!(bb.rows[0].get_bit(1), 0);
        assert_eq!(bb.rows[0].get_bit(2), 1);
        assert_eq!(bb.rows[0].get_bit(3), 0);
    }

    #[test]
    fn extract_handles_unaligned_bytes() {
        let mut row = BitRow::new();
        row.push_bits(0b1011, 4);
        row.push_bits(0b0011_0101, 8);
        assert_eq!(row.get_bit(0), 1);
        assert_eq!(row.get_bit(3), 1);
        assert_eq!(row.extract(4, 8), vec![0b0011_0101]);
    }

    #[test]
    fn patterns_are_found_at_every_offset() {
        let mut row = BitRow::new();
        row.push_bits(0b0101_1010_1100, 12);
        assert_eq!(row.find_pattern(&[0b1010_1100], 8), Some(4));
    }
}

/// Turn a binary mark/space trace into pulse/gap widths, for FSK line codes.
///
/// `mark` is the duration above the slicing level and `space` the duration
/// below it, both in microseconds. This is the same shape the OOK detector
/// produces, so the PCM and PWM slicers can be reused for `FSK_PULSE_*`
/// protocols.
pub fn pulses_from_disc(disc: &[f32], rate_hz: f64, level: f32) -> Vec<Pulse> {
    if disc.len() < 2 || rate_hz <= 0.0 {
        return Vec::new();
    }
    let to_us = 1e6 / rate_hz;
    let mut out = Vec::new();
    let mut high = disc[0] > level;
    let mut start = 0usize;
    let mut last_mark_end = 0usize;
    let mut last_mark_start = 0usize;
    let mut have_mark = false;
    for i in 1..disc.len() {
        let now = disc[i] > level;
        if now != high {
            if high {
                last_mark_start = start;
                last_mark_end = i;
                have_mark = true;
            } else if have_mark {
                out.push(Pulse {
                    high_us: (last_mark_end - last_mark_start) as f32 * to_us as f32,
                    low_us: (i - last_mark_end) as f32 * to_us as f32,
                });
            }
            high = now;
            start = i;
        }
    }
    if high {
        let end = disc.len();
        if have_mark {
            out.push(Pulse {
                high_us: (last_mark_end - last_mark_start) as f32 * to_us as f32,
                low_us: (start - last_mark_end) as f32 * to_us as f32,
            });
        }
        out.push(Pulse {
            high_us: (end - start) as f32 * to_us as f32,
            low_us: 0.0,
        });
    } else if have_mark {
        // The trace ended on a space, so the last mark has not been emitted
        // yet. Give it the space up to the end as its gap.
        out.push(Pulse {
            high_us: (last_mark_end - last_mark_start) as f32 * to_us as f32,
            low_us: (disc.len() - last_mark_end) as f32 * to_us as f32,
        });
    }
    out
}
