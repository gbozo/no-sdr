//! RDS (Radio Data System) decoder.
//!
//! The decoder recovers the 57 kHz BPSK subcarrier using the cubed 19 kHz
//! pilot as a coherent reference, slices the 2375 baud biphase symbols with
//! several timing phases, and searches for the four-block group sync words
//! using the RDS (26,16) BCH syndrome.  Once synced it extracts PI, PTY, PS,
//! RadioText, alternative frequencies and the 4A clock group.

use std::collections::VecDeque;

use num_complex::Complex32;

const RDS_BITRATE: f64 = 1187.5;
const RDS_SYMBOL_RATE: f64 = RDS_BITRATE * 2.0;
const SYNC_BITS: usize = 104;
/// Generator polynomial x^10 + x^8 + x^7 + x^5 + x^4 + x^3 + 1.
const POLY: u32 = 0x5B9;
const OFFSET_A: u16 = 0x0FC;
const OFFSET_B: u16 = 0x198;
const OFFSET_C: u16 = 0x168;
const OFFSET_CP: u16 = 0x350;
const OFFSET_D: u16 = 0x1B4;

const PTY_NAMES: [&str; 32] = [
    "None",
    "News",
    "Current Affairs",
    "Information",
    "Sport",
    "Education",
    "Drama",
    "Culture",
    "Science",
    "Varied",
    "Pop Music",
    "Rock Music",
    "Easy Listening",
    "Light Classics",
    "Serious Classics",
    "Other Music",
    "Weather",
    "Finance",
    "Children's",
    "Social Affairs",
    "Religion",
    "Phone In",
    "Travel",
    "Leisure",
    "Jazz Music",
    "Country Music",
    "National Music",
    "Oldies Music",
    "Folk Music",
    "Documentary",
    "Alarm Test",
    "Alarm",
];

#[derive(Debug, Clone, Default)]
pub struct RdsData {
    pub pi: u16,
    pub pty: u8,
    pub tp: bool,
    pub ps: String,
    pub rt: String,
    pub af: Vec<u8>,
    pub synced: bool,
    pub clock: Option<RdsClock>,
    pub last_group: Option<u8>,
    pub groups: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RdsClock {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub offset_half_hours: i8,
}

struct Pipeline {
    acc: f64,
    phase: f64,
    prev_symbol: Option<bool>,
    last_bit: bool,
    bits: VecDeque<bool>,
    data: RdsData,
    group_count: u64,
    ps_buf: [u8; 8],
    ps_mask: u8,
    rt_buf: [u8; 64],
    rt_mask: u64,
}

impl Pipeline {
    fn new(phase: f64) -> Self {
        Self {
            acc: phase,
            phase,
            prev_symbol: None,
            last_bit: false,
            bits: VecDeque::with_capacity(SYNC_BITS * 2),
            data: RdsData::default(),
            group_count: 0,
            ps_buf: [b' '; 8],
            ps_mask: 0,
            rt_buf: [b' '; 64],
            rt_mask: 0,
        }
    }

    fn push_symbol(&mut self, sign: bool) {
        // Biphase pairs: (+,-) or (-,+).  The first symbol is the raw bit,
        // then differential decoding against the previous data bit.
        if let Some(first) = self.prev_symbol.take() {
            let raw = first;
            let bit = raw ^ self.last_bit;
            self.last_bit = bit;
            self.push_bit(bit);
        } else {
            self.prev_symbol = Some(sign);
        }
    }

    fn push_bit(&mut self, bit: bool) {
        self.bits.push_back(bit);
        if self.data.synced {
            if self.bits.len() >= SYNC_BITS {
                self.consume_group();
            }
        } else {
            if self.bits.len() > SYNC_BITS {
                self.bits.pop_front();
            }
            if self.bits.len() >= SYNC_BITS {
                self.search_sync();
            }
        }
        if self.bits.len() > SYNC_BITS * 2 {
            let excess = self.bits.len() - SYNC_BITS;
            self.bits.drain(..excess);
        }
    }

    fn read_group(&self, start: usize) -> [u32; 4] {
        let mut blocks = [0u32; 4];
        for (bi, block) in blocks.iter_mut().enumerate() {
            let mut v = 0u32;
            for k in 0..26 {
                v = (v << 1) | self.bits[start + bi * 26 + k] as u32;
            }
            *block = v;
        }
        blocks
    }

    fn is_sync(blocks: &[u32; 4]) -> bool {
        let s = [
            syndrome(blocks[0]),
            syndrome(blocks[1]),
            syndrome(blocks[2]),
            syndrome(blocks[3]),
        ];
        s[0] == OFFSET_A
            && s[1] == OFFSET_B
            && (s[2] == OFFSET_C || s[2] == OFFSET_CP)
            && s[3] == OFFSET_D
    }

    fn search_sync(&mut self) {
        let n = self.bits.len();
        let mut found = None;
        for start in 0..=n.saturating_sub(SYNC_BITS) {
            let blocks = self.read_group(start);
            if Self::is_sync(&blocks) {
                found = Some((start, blocks));
                break;
            }
        }
        if let Some((start, blocks)) = found {
            if start > 0 {
                self.bits.drain(..start);
            }
            self.bits.drain(..SYNC_BITS);
            self.data.synced = true;
            self.data.pi = (blocks[0] >> 10) as u16;
            self.group_count += 1;
            self.data.groups += 1;
            self.parse_group(blocks);
        }
    }

    fn consume_group(&mut self) {
        if self.bits.len() < SYNC_BITS {
            return;
        }
        let blocks = self.read_group(0);
        if !Self::is_sync(&blocks) {
            self.data.synced = false;
            // Drop one bit and re-acquire.
            self.bits.pop_front();
            return;
        }
        self.bits.drain(..SYNC_BITS);
        self.data.pi = (blocks[0] >> 10) as u16;
        self.group_count += 1;
        self.data.groups += 1;
        self.parse_group(blocks);
    }

    fn parse_group(&mut self, blocks: [u32; 4]) {
        let b = (blocks[1] >> 10) as u16;
        let group_type = (b >> 12) as u8;
        let version = ((b >> 11) & 1) as u8;
        let tp = ((b >> 10) & 1) != 0;
        let pty = ((b >> 5) & 0x1f) as u8;
        self.data.tp = tp;
        self.data.pty = pty;
        self.data.last_group = Some(group_type << 1 | version as u8);
        let c = (blocks[2] >> 10) as u16;
        let d = (blocks[3] >> 10) as u16;
        match (group_type, version) {
            (0, _) => {
                let chars = [d as u8, (d >> 8) as u8];
                let seg = (b & 0x3) as usize;
                let pos = seg * 2;
                if pos + 1 < self.ps_buf.len() {
                    self.ps_buf[pos] = rds_char(chars[0]);
                    self.ps_buf[pos + 1] = rds_char(chars[1]);
                    self.ps_mask |= (1 << pos) | (1 << (pos + 1));
                    if self.ps_mask == 0xff {
                        self.data.ps = String::from_utf8_lossy(&self.ps_buf).trim().to_string();
                    }
                }
                if version == 0 {
                    let af1 = (c >> 8) as u8;
                    let af2 = c as u8;
                    for af in [af1, af2] {
                        if af != 0 && af != 0xe0 && !self.data.af.contains(&af) {
                            self.data.af.push(af);
                        }
                    }
                }
            }
            (2, _) => {
                let seg = (b & 0xf) as usize;
                let bytes = [c as u8, (c >> 8) as u8, d as u8, (d >> 8) as u8];
                let pos = seg * 4;
                if pos + 3 < self.rt_buf.len() {
                    for (k, &ch) in bytes.iter().enumerate() {
                        self.rt_buf[pos + k] = rds_char(ch);
                        self.rt_mask |= 1u64 << (pos + k);
                    }
                    let end = 64.min(seg * 4 + 4);
                    let mut text = String::with_capacity(end);
                    for &ch in &self.rt_buf[..end] {
                        text.push(ch as char);
                    }
                    self.data.rt = text.trim_end().to_string();
                }
            }
            (4, 0) => {
                let mjd = ((b as u32 & 0x3) << 15) | ((c as u32) >> 1);
                let hour = (((c & 1) << 4) | ((d >> 12) & 0xf)) as u8;
                let minute = ((d >> 6) & 0x3f) as u8;
                let offset = (d & 0x1f) as i8;
                let offset = if offset >= 16 { offset - 32 } else { offset };
                let (year, month, day) = mjd_to_date(mjd);
                self.data.clock = Some(RdsClock {
                    year,
                    month,
                    day,
                    hour,
                    minute,
                    offset_half_hours: offset,
                });
            }
            _ => {}
        }
    }
}

/// Map RDS's 8-bit character set to something printable.  The common
/// subset is ISO-646 with a few accents; non-printable bytes become spaces.
fn rds_char(b: u8) -> u8 {
    if (0x20..0x7f).contains(&b) {
        b
    } else {
        b' '
    }
}

fn syndrome(mut block: u32) -> u16 {
    for i in (10..26).rev() {
        if block & (1 << i) != 0 {
            block ^= POLY << (i - 10);
        }
    }
    (block & 0x3ff) as u16
}

/// Convert a Modified Julian Date to a calendar date.
pub fn mjd_to_date(mjd: u32) -> (i32, u8, u8) {
    let jd = mjd as i64 + 2_400_001;
    let a = jd + 32_044;
    let b = (4 * a + 3) / 146_097;
    let c = a - (146_097 * b) / 4;
    let d = (4 * c + 3) / 1461;
    let e = c - (1461 * d) / 4;
    let m = (5 * e + 2) / 153;
    let day = e - (153 * m + 2) / 5 + 1;
    let month = m + 3 - 12 * (m / 10);
    let year = 100 * b + d - 4800 + m / 10;
    (year as i32, month as u8, day as u8)
}

/// Multi-phase RDS demodulator.
pub struct RdsDecoder {
    fs: f64,
    lp: Complex32,
    lp_alpha: f32,
    pipelines: Vec<Pipeline>,
    best: usize,
}

impl RdsDecoder {
    pub fn new(fs: f32) -> Self {
        let lp_alpha = 1.0 - (-2.0 * std::f32::consts::PI * 2400.0 / fs).exp();
        let pipelines = (0..8).map(|i| Pipeline::new(i as f64 / 8.0)).collect();
        Self {
            fs: fs as f64,
            lp: Complex32::new(0.0, 0.0),
            lp_alpha,
            pipelines,
            best: 0,
        }
    }

    pub fn reset(&mut self) {
        self.lp = Complex32::new(0.0, 0.0);
        for p in &mut self.pipelines {
            let phase = p.phase;
            *p = Pipeline::new(phase);
        }
    }

    /// Feed one MPX sample and the coherent 57 kHz carrier (the pilot cubed).
    pub fn process(&mut self, mpx: f32, carrier_57k: Complex32) {
        let mixed = Complex32::new(mpx, 0.0) * carrier_57k.conj();
        self.lp += (mixed - self.lp) * self.lp_alpha;
        let sign = self.lp.re >= 0.0;
        let step = RDS_SYMBOL_RATE / self.fs;
        for p in &mut self.pipelines {
            p.acc += step;
            if p.acc >= 1.0 {
                p.acc -= 1.0;
                p.push_symbol(sign);
            }
        }
        let mut best = 0;
        for (i, p) in self.pipelines.iter().enumerate() {
            if p.group_count > self.pipelines[best].group_count {
                best = i;
            }
        }
        self.best = best;
    }

    pub fn data(&self) -> &RdsData {
        &self.pipelines[self.best].data
    }

    pub fn synced(&self) -> bool {
        self.pipelines[self.best].data.synced
    }

    pub fn pty_name(&self) -> &'static str {
        PTY_NAMES
            .get(self.data().pty as usize)
            .copied()
            .unwrap_or("None")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syndrome_zero() {
        assert_eq!(syndrome(0), 0);
    }

    #[test]
    fn mjd_epoch() {
        assert_eq!(mjd_to_date(0), (1858, 11, 17));
    }
}
