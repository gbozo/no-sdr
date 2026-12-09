//! RDS (Radio Data System) decoder.
//!
//! The decoder recovers the 57 kHz BPSK subcarrier using the coherent
//! reference supplied by the WFM demodulator (the cubed 19 kHz pilot),
//! slices the 2375 baud biphase symbols with several timing phases, and
//! searches for the four-block group sync words using the RDS (26,16) BCH
//! syndrome.  Once synced it extracts PI, PTY, TP, PS, RadioText,
//! alternative frequencies, decoder identification bits and the 4A clock
//! group.
//!
//! Group sync follows the block offset words rather than assuming a group
//! always starts at block A.  Every block is checked individually, short
//! error bursts are corrected, and bad blocks are carried as missing so a
//! single corrupt block does not throw away the surrounding group.

use std::collections::HashMap;
use std::sync::OnceLock;

use num_complex::Complex32;

const RDS_BITRATE: f64 = 1187.5;
const RDS_SYMBOL_RATE: f64 = RDS_BITRATE * 2.0;
const BLOCK_BITS: usize = 26;
const BLOCK_MASK: u32 = (1 << BLOCK_BITS) - 1;
/// Consecutive good blocks needed before data from a new sync is trusted.
const SYNC_CONFIRM_BLOCKS: u32 = 2;
/// Consecutive uncorrectable blocks tolerated before dropping sync.
const MAX_BLOCK_ERRORS: u32 = 3;
/// Longest error burst corrected in tracking.  Two bits covers the
/// single-bit and adjacent-pair errors a marginal signal produces while
/// keeping the false-correction rate low (the same trade-off the reference
/// decoder documents).
const MAX_BURST: usize = 2;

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
    /// Traffic announcement flag from group 0.
    pub ta: bool,
    /// Music/speech flag from group 0 (true = music).
    pub ms: bool,
    pub ps: String,
    pub rt: String,
    /// Alternative-frequency channel codes (1..=204).  Use
    /// [`RdsData::af_frequencies_mhz`] for the corresponding frequencies.
    pub af: Vec<u8>,
    /// True once an AF Method B list header (AF count or LF/MF marker) is seen.
    pub af_method_b: bool,
    /// Number of AFs advertised by an AF Method B header (1..=25).
    pub af_count: Option<u8>,
    /// True when the AF Method B list says LF/MF frequencies follow.
    pub af_lf_mf: bool,
    /// Decoder identification bits, d3..d0 mapped to bits 3..0.
    pub di: u8,
    /// Extended country code from group 1A slow labelling variant 0.
    pub ecc: Option<u8>,
    /// Language code from group 1A slow labelling variant 3.
    pub language: Option<u8>,
    /// Programme item number (start day/hour/minute) from group 1.
    pub pin: Option<RdsProgrammeItem>,
    /// Programme type name from group 10A.
    pub ptyn: String,
    /// Enhanced Other Networks entries from group 14A.
    pub eon: Vec<EonEntry>,
    /// Open Data Application registrations from group 3A.
    pub oda: Vec<OdaEntry>,
    pub synced: bool,
    pub clock: Option<RdsClock>,
    pub last_group: Option<u8>,
    pub groups: u64,
}

impl RdsData {
    pub fn pty_name(&self) -> &'static str {
        PTY_NAMES.get(self.pty as usize).copied().unwrap_or("None")
    }

    /// Decode the stored AF channel codes to MHz.
    pub fn af_frequencies_mhz(&self) -> Vec<f32> {
        decode_af_frequencies(&self.af)
    }

    /// ODA application id assigned to a group type code, if any.
    pub fn oda_app_for(&self, group: u8) -> Option<u16> {
        self.oda
            .iter()
            .find(|entry| entry.group == group)
            .map(|entry| entry.app_id)
    }
}

fn decode_af_frequencies(codes: &[u8]) -> Vec<f32> {
    // AF code 1 is 87.6 MHz; code 204 is 107.9 MHz.
    codes
        .iter()
        .map(|&code| ((87.5 + code as f32 * 0.1) * 10.0).round() / 10.0)
        .collect()
}

/// One Enhanced Other Networks entry (group 14A).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EonEntry {
    pub pi: u16,
    pub tp: bool,
    pub ps: String,
    /// Mapped AF channel codes (1..=204); see [`EonEntry::af_frequencies_mhz`].
    pub af: Vec<u8>,
    /// Mapped FM frequencies from variants 5-9 (channel codes 1..=204).
    pub mapped_frequencies: Vec<u8>,
    pub has_linkage: bool,
    pub linkage_set: Option<u16>,
    pub pty: Option<u8>,
    pub ta: bool,
    pub pin: Option<RdsProgrammeItem>,
    pub broadcaster_data: Option<u16>,
}

impl EonEntry {
    pub fn af_frequencies_mhz(&self) -> Vec<f32> {
        decode_af_frequencies(&self.af)
    }

    pub fn mapped_frequencies_mhz(&self) -> Vec<f32> {
        decode_af_frequencies(&self.mapped_frequencies)
    }

    pub fn pty_name(&self) -> &'static str {
        self.pty
            .and_then(|pty| PTY_NAMES.get(pty as usize).copied())
            .unwrap_or("None")
    }
}

/// Programme item number from group 1A/1B.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RdsProgrammeItem {
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

/// One Open Data Application registration from group 3A and the most recent
/// payload seen in the assigned group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OdaEntry {
    /// Group type code: `(group_number << 1) | version_b`.
    pub group: u8,
    /// Application identifier from block D.
    pub app_id: u16,
    /// Application-specific message bits from block C.
    pub message: u16,
    pub last_data: Option<OdaPayload>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OdaPayload {
    pub block_b: u16,
    pub block_c: Option<u16>,
    pub block_d: Option<u16>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RdsClock {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub offset_half_hours: i8,
}

/// One of the four block offset words (plus C' for version-B groups).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offset {
    A,
    B,
    C,
    CPrime,
    D,
}

impl Offset {
    fn index(self) -> usize {
        match self {
            Offset::A => 0,
            Offset::B => 1,
            Offset::C | Offset::CPrime => 2,
            Offset::D => 3,
        }
    }

    fn next(self) -> Offset {
        match self {
            Offset::A => Offset::B,
            Offset::B => Offset::C,
            Offset::C | Offset::CPrime => Offset::D,
            Offset::D => Offset::A,
        }
    }

    fn syndrome(self) -> u16 {
        match self {
            Offset::A => OFFSET_A,
            Offset::B => OFFSET_B,
            Offset::C => OFFSET_C,
            Offset::CPrime => OFFSET_CP,
            Offset::D => OFFSET_D,
        }
    }

    fn from_syndrome(s: u16) -> Option<Offset> {
        match s {
            OFFSET_A => Some(Offset::A),
            OFFSET_B => Some(Offset::B),
            OFFSET_C => Some(Offset::C),
            OFFSET_CP => Some(Offset::CPrime),
            OFFSET_D => Some(Offset::D),
            _ => None,
        }
    }

    /// A version-A C block and a version-B C' block both occupy the third
    /// position; either is acceptable when C is expected.
    fn matches(self, expected: Offset) -> bool {
        self == expected
            || matches!(
                (self, expected),
                (Offset::C, Offset::CPrime) | (Offset::CPrime, Offset::C)
            )
    }
}

/// Syndrome -> error pattern for every burst of up to [`MAX_BURST`] bits.
fn burst_table() -> &'static HashMap<u16, u32> {
    static TABLE: OnceLock<HashMap<u16, u32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map = HashMap::new();
        for len in 1..=MAX_BURST {
            let interior = if len <= 2 { 1u32 } else { 1 << (len - 2) };
            for fill in 0..interior {
                let pattern = if len == 1 {
                    1u32
                } else {
                    1 | (fill << 1) | (1 << (len - 1))
                };
                for pos in 0..=(BLOCK_BITS - len) {
                    let err = pattern << pos;
                    map.entry(syndrome(err)).or_insert(err);
                }
            }
        }
        map
    })
}

/// Try to repair a short burst so the block matches `expected`.
fn correct_block(register: u32, expected: Offset) -> Option<u32> {
    let actual = syndrome(register);
    let mut wants = [expected.syndrome(), 0];
    if expected == Offset::C {
        wants[1] = OFFSET_CP;
    } else if expected == Offset::CPrime {
        wants[1] = OFFSET_C;
    }
    for want in wants {
        if want == 0 {
            continue;
        }
        let error_syndrome = actual ^ want;
        if let Some(&err) = burst_table().get(&error_syndrome) {
            return Some(register ^ err);
        }
    }
    None
}

fn info_bits(block: u32) -> u16 {
    ((block >> 10) & 0xffff) as u16
}

/// Block-level sync state.  Starts on any valid offset word so groups can be
/// acquired at B, C or D as well as at A.
struct BlockSync {
    register: u32,
    bit_count: usize,
    synced: bool,
    confirmed: bool,
    expected: Offset,
    block_index: usize,
    group: [Option<u16>; 4],
    error_count: u32,
    good_blocks: u32,
}

impl BlockSync {
    fn new() -> Self {
        Self {
            register: 0,
            bit_count: 0,
            synced: false,
            confirmed: false,
            expected: Offset::A,
            block_index: 0,
            group: [None; 4],
            error_count: 0,
            good_blocks: 0,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    /// Push one data bit.  Returns a complete group when the fourth block of
    /// a group has been received.
    fn push_bit(&mut self, bit: bool) -> Option<[Option<u16>; 4]> {
        self.register = ((self.register << 1) | bit as u32) & BLOCK_MASK;

        if !self.synced {
            let offset = Offset::from_syndrome(syndrome(self.register))?;
            self.synced = true;
            self.confirmed = false;
            self.block_index = offset.index();
            self.expected = offset.next();
            self.bit_count = 0;
            self.error_count = 0;
            self.good_blocks = 1;
            self.group = [None; 4];
            self.group[self.block_index] = Some(info_bits(self.register));
            self.block_index = (self.block_index + 1) & 3;
            return None;
        }

        self.bit_count += 1;
        if self.bit_count < BLOCK_BITS {
            return None;
        }
        self.bit_count = 0;

        let actual = Offset::from_syndrome(syndrome(self.register));
        let matched = actual.is_some_and(|a| a.matches(self.expected));

        if matched {
            self.group[self.block_index] = Some(info_bits(self.register));
            self.error_count = 0;
            self.good_blocks += 1;
        } else if let Some(fixed) = correct_block(self.register, self.expected) {
            self.group[self.block_index] = Some(info_bits(fixed));
            self.error_count = 0;
            self.good_blocks += 1;
        } else {
            self.group[self.block_index] = None;
            self.error_count += 1;
            if !self.confirmed || self.error_count > MAX_BLOCK_ERRORS {
                self.reset();
                return None;
            }
        }

        if !self.confirmed && self.good_blocks >= SYNC_CONFIRM_BLOCKS {
            self.confirmed = true;
        }

        self.expected = self.expected.next();
        self.block_index = (self.block_index + 1) & 3;

        if self.block_index == 0 {
            let group = self.group;
            self.group = [None; 4];
            // A group that starts at C or D has no useful block B; drop it
            // rather than feeding a partial group to the parser.
            if self.confirmed && (group[0].is_some() || group[1].is_some()) {
                return Some(group);
            }
        }
        None
    }
}

#[derive(Clone, Default)]
struct EonState {
    tp: bool,
    ps_buf: [u8; 8],
    ps: String,
    af: Vec<u8>,
    mapped_frequencies: Vec<u8>,
    has_linkage: bool,
    linkage_set: Option<u16>,
    pty: Option<u8>,
    ta: bool,
    pin: Option<RdsProgrammeItem>,
    broadcaster_data: Option<u16>,
}

struct Pipeline {
    acc: f64,
    phase: f64,
    /// Discard the first biphase symbol to try the opposite pair parity.
    skip_first: bool,
    prev_symbol: Option<bool>,
    last_bit: bool,
    sync: BlockSync,
    data: RdsData,
    group_count: u64,
    ps_buf: [u8; 8],
    ps_mask: u8,
    rt_buf: [u8; 64],
    rt_len: usize,
    rt_version: Option<u8>,
    rt_ab: Option<bool>,
    ptyn_buf: [u8; 8],
    ptyn_ab: Option<bool>,
    eon: HashMap<u16, EonState>,
    missing_pi: u8,
}

impl Pipeline {
    fn new(phase: f64) -> Self {
        Self::with_parity(phase, false)
    }

    fn with_parity(phase: f64, skip_first: bool) -> Self {
        Self {
            acc: phase,
            phase,
            skip_first,
            prev_symbol: None,
            last_bit: false,
            sync: BlockSync::new(),
            data: RdsData::default(),
            group_count: 0,
            ps_buf: [b' '; 8],
            ps_mask: 0,
            rt_buf: [b' '; 64],
            rt_len: 64,
            rt_version: None,
            rt_ab: None,
            ptyn_buf: [b' '; 8],
            ptyn_ab: None,
            eon: HashMap::new(),
            missing_pi: 0,
        }
    }

    fn push_symbol(&mut self, sign: bool) {
        if self.skip_first {
            self.skip_first = false;
            return;
        }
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
        if let Some(group) = self.sync.push_bit(bit) {
            self.data.synced = true;
            self.group_count += 1;
            self.data.groups += 1;
            self.parse_group(group);
        } else {
            self.data.synced = self.sync.synced && self.sync.confirmed;
        }
    }

    fn reset_station(&mut self) {
        self.ps_buf = [b' '; 8];
        self.ps_mask = 0;
        self.rt_buf = [b' '; 64];
        self.rt_len = 64;
        self.rt_version = None;
        self.rt_ab = None;
        self.ptyn_buf = [b' '; 8];
        self.ptyn_ab = None;
        self.eon.clear();
        self.data.ps.clear();
        self.data.rt.clear();
        self.data.ta = false;
        self.data.ms = false;
        self.data.af.clear();
        self.data.af_method_b = false;
        self.data.af_count = None;
        self.data.af_lf_mf = false;
        self.data.di = 0;
        self.data.ecc = None;
        self.data.language = None;
        self.data.pin = None;
        self.data.ptyn.clear();
        self.data.eon.clear();
        self.data.oda.clear();
        self.data.clock = None;
        self.missing_pi = 0;
    }

    fn parse_group(&mut self, blocks: [Option<u16>; 4]) {
        let [a, b, c, d] = blocks;

        let b = match b {
            Some(b) => b,
            None => {
                // Block B is needed to interpret the group.  Still keep the
                // PI current when block A was received.
                if let Some(pi) = a {
                    self.update_pi(pi);
                }
                return;
            }
        };

        let group_type = (b >> 12) as u8;
        let version = ((b >> 11) & 1) as u8;
        let tp = ((b >> 10) & 1) != 0;
        let pty = ((b >> 5) & 0x1f) as u8;

        // In a version-B group block C carries the PI and can stand in for a
        // missed block A.  Allow one group without a PI before giving up.
        let pi = a.or_else(|| if version == 1 { c } else { None });
        if let Some(pi) = pi {
            self.update_pi(pi);
        } else {
            self.missing_pi = self.missing_pi.saturating_add(1);
            if self.missing_pi > 1 {
                return;
            }
        }

        self.data.tp = tp;
        self.data.pty = pty;
        let group_code = (group_type << 1) | version;
        self.data.last_group = Some(group_code);
        self.capture_oda_data(group_code, b, c, d);

        match (group_type, version) {
            (0, _) => self.parse_group0(b, c, d),
            (1, _) => self.parse_group1(version, c, d),
            (2, _) => self.parse_group2(b, version, c, d),
            (3, 0) => self.parse_group3a(b, c, d),
            (4, 0) => self.parse_group4a(b, c, d),
            (10, 0) => self.parse_group10a(b, c, d),
            (14, 0) => self.parse_group14a(b, c, d),
            _ => {}
        }
    }

    fn update_pi(&mut self, pi: u16) {
        if self.data.pi != pi {
            // New station (or a retune): station-dependent text and lists no
            // longer belong to this PI.
            self.reset_station();
            self.data.pi = pi;
        }
    }

    fn parse_group0(&mut self, b: u16, c: Option<u16>, d: Option<u16>) {
        let segment = (b & 0x3) as usize;
        let version = ((b >> 11) & 1) as u8;
        let di = ((b >> 2) & 1) as u8;

        // Group 0 block B: TA (bit 4), M/S (bit 3), DI bit (bit 2) and the
        // two-bit segment address (bits 1..0).  Segment 0 carries d3.
        self.data.ta = ((b >> 4) & 1) != 0;
        self.data.ms = ((b >> 3) & 1) != 0;
        let di_mask = 1u8 << (3 - segment);
        self.data.di = (self.data.di & !di_mask) | (di << (3 - segment));

        if version == 0 {
            if let Some(c) = c {
                for code in [(c >> 8) as u8, c as u8] {
                    self.add_af_code(code);
                }
            }
        }

        if let Some(d) = d {
            let pos = segment * 2;
            self.ps_buf[pos] = text_char((d >> 8) as u8);
            self.ps_buf[pos + 1] = text_char(d as u8);
            self.ps_mask |= (1 << pos) | (1 << (pos + 1));
            if self.ps_mask == 0xff {
                self.data.ps = decode_text(&self.ps_buf, false);
            }
        }
    }

    fn add_af_code(&mut self, code: u8) {
        match code {
            1..=204 => {
                if !self.data.af.contains(&code) {
                    self.data.af.push(code);
                }
            }
            205 => {} // filler
            224 => {
                // No AF exists.
                self.data.af.clear();
                self.data.af_method_b = false;
                self.data.af_count = Some(0);
                self.data.af_lf_mf = false;
            }
            225..=249 => {
                // AF Method B header: number of AFs in the list.
                self.data.af_method_b = true;
                self.data.af_count = Some(code - 224);
            }
            250 => {
                // AF Method B: LF/MF frequencies follow.
                self.data.af_method_b = true;
                self.data.af_lf_mf = true;
            }
            _ => {}
        }
    }

    fn parse_group3a(&mut self, b: u16, c: Option<u16>, d: Option<u16>) {
        let (c, d) = match (c, d) {
            (Some(c), Some(d)) => (c, d),
            _ => return,
        };
        let group = (b & 0x1f) as u8;
        if let Some(entry) = self.data.oda.iter_mut().find(|entry| entry.group == group) {
            entry.app_id = d;
            entry.message = c;
        } else {
            self.data.oda.push(OdaEntry {
                group,
                app_id: d,
                message: c,
                last_data: None,
            });
            self.data.oda.sort_by_key(|entry| entry.group);
        }
    }

    fn capture_oda_data(&mut self, group: u8, b: u16, c: Option<u16>, d: Option<u16>) {
        if let Some(entry) = self.data.oda.iter_mut().find(|entry| entry.group == group) {
            entry.last_data = Some(OdaPayload {
                block_b: b,
                block_c: c,
                block_d: d,
            });
        }
    }

    fn parse_group1(&mut self, version: u8, c: Option<u16>, d: Option<u16>) {
        if version == 0 {
            if let Some(c) = c {
                // Block C: LA (bit 15), slow-labelling variant (bits 14..12),
                // variant data (bits 11..0).
                let variant = (c >> 12) & 0x7;
                match variant {
                    0 => self.data.ecc = Some((c & 0xff) as u8),
                    3 => self.data.language = Some((c & 0xff) as u8),
                    _ => {}
                }
            }
        }

        if let Some(d) = d {
            self.data.pin = if d == 0 {
                None
            } else {
                decode_programme_item(d).or(self.data.pin)
            };
        }
    }

    fn parse_group14a(&mut self, b: u16, c: Option<u16>, d: Option<u16>) {
        let on_pi = match d {
            Some(d) => d,
            None => return,
        };
        let variant = (b & 0xf) as usize;
        let tp = ((b >> 4) & 1) != 0;

        let entry = self.eon.entry(on_pi).or_default();
        entry.tp = tp;
        if let Some(c) = c {
            match variant {
                0..=3 => {
                    let pos = variant * 2;
                    entry.ps_buf[pos] = (c >> 8) as u8;
                    entry.ps_buf[pos + 1] = c as u8;
                    entry.ps = decode_text(&entry.ps_buf, false);
                }
                4 => {
                    // Mapped AF list for the other network.
                    for code in [(c >> 8) as u8, c as u8] {
                        if (1..=204).contains(&code) && !entry.af.contains(&code) {
                            entry.af.push(code);
                        }
                    }
                }
                5..=9 => {
                    // One mapped FM frequency per variant, low byte.
                    let code = c as u8;
                    if (1..=204).contains(&code) && !entry.mapped_frequencies.contains(&code) {
                        entry.mapped_frequencies.push(code);
                    }
                }
                12 => {
                    entry.has_linkage = (c & 0x8000) != 0;
                    let lsn = c & 0x0fff;
                    entry.linkage_set = if entry.has_linkage && lsn != 0 {
                        Some(lsn)
                    } else {
                        None
                    };
                }
                13 => {
                    entry.pty = Some(((c >> 11) & 0x1f) as u8);
                    entry.ta = (c & 1) != 0;
                }
                14 => {
                    entry.pin = if c == 0 {
                        None
                    } else {
                        decode_programme_item(c).or(entry.pin)
                    };
                }
                15 => entry.broadcaster_data = Some(c),
                _ => {}
            }
        }

        let mut list: Vec<EonEntry> = self
            .eon
            .iter()
            .map(|(&pi, e)| EonEntry {
                pi,
                tp: e.tp,
                ps: e.ps.clone(),
                af: e.af.clone(),
                mapped_frequencies: e.mapped_frequencies.clone(),
                has_linkage: e.has_linkage,
                linkage_set: e.linkage_set,
                pty: e.pty,
                ta: e.ta,
                pin: e.pin,
                broadcaster_data: e.broadcaster_data,
            })
            .collect();
        list.sort_by_key(|e| e.pi);
        self.data.eon = list;
    }

    fn parse_group2(&mut self, b: u16, version: u8, c: Option<u16>, d: Option<u16>) {
        let ab = ((b >> 4) & 1) != 0;
        if self.rt_ab != Some(ab) {
            if self.rt_ab.is_some() {
                self.rt_buf = [b' '; 64];
            }
            self.rt_ab = Some(ab);
        }
        if self.rt_version != Some(version) {
            if self.rt_version.is_some() {
                self.rt_buf = [b' '; 64];
            }
            self.rt_version = Some(version);
            self.rt_len = if version == 0 { 64 } else { 32 };
        }

        let segment = (b & 0xf) as usize;
        if version == 0 {
            // 2A: four characters per group from blocks C and D.
            let pos = segment * 4;
            if let Some(c) = c {
                self.rt_buf[pos] = text_char((c >> 8) as u8);
                self.rt_buf[pos + 1] = text_char(c as u8);
            }
            if let Some(d) = d {
                self.rt_buf[pos + 2] = text_char((d >> 8) as u8);
                self.rt_buf[pos + 3] = text_char(d as u8);
            }
        } else if let Some(d) = d {
            // 2B: two characters per group from block D; block C is the PI.
            let pos = segment * 2;
            self.rt_buf[pos] = text_char((d >> 8) as u8);
            self.rt_buf[pos + 1] = text_char(d as u8);
        }

        self.data.rt = decode_text(&self.rt_buf[..self.rt_len], true);
    }

    fn parse_group4a(&mut self, b: u16, c: Option<u16>, d: Option<u16>) {
        let (c, d) = match (c, d) {
            (Some(c), Some(d)) => (c, d),
            _ => return,
        };
        let mjd = ((b as u32 & 0x3) << 15) | (c as u32 >> 1);
        let hour = (((c & 1) << 4) | (d >> 12)) as u8;
        let minute = ((d >> 6) & 0x3f) as u8;
        let offset_magnitude = (d & 0x1f) as i8;
        // Bit 5 is the sign; bits 4..0 are the magnitude in half-hours.
        let offset_half_hours = if d & 0x20 != 0 {
            -offset_magnitude
        } else {
            offset_magnitude
        };

        if hour > 23 || minute > 59 || mjd < 15_079 {
            return;
        }
        let (year, month, day) = mjd_to_date(mjd);
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1900 {
            return;
        }

        self.data.clock = Some(RdsClock {
            year,
            month,
            day,
            hour,
            minute,
            offset_half_hours,
        });
    }

    fn parse_group10a(&mut self, b: u16, c: Option<u16>, d: Option<u16>) {
        let ab = ((b >> 4) & 1) != 0;
        if self.ptyn_ab != Some(ab) {
            if self.ptyn_ab.is_some() {
                self.ptyn_buf = [b' '; 8];
            }
            self.ptyn_ab = Some(ab);
        }
        let segment = (b & 0x1) as usize;
        let pos = segment * 4;
        if let Some(c) = c {
            self.ptyn_buf[pos] = text_char((c >> 8) as u8);
            self.ptyn_buf[pos + 1] = text_char(c as u8);
        }
        if let Some(d) = d {
            self.ptyn_buf[pos + 2] = text_char((d >> 8) as u8);
            self.ptyn_buf[pos + 3] = text_char(d as u8);
        }
        self.data.ptyn = decode_text(&self.ptyn_buf, false);
    }
}

/// Map the printable 8-bit RDS character subset.  CR is preserved so the
/// RadioText builder can use it as a terminator; other control bytes become
/// spaces.
/// RDS character set, EN 50067:1998 Annex E (G0), codes 0x80-0xFF.
const RDS_HIGH: [char; 128] = [
    'á', 'à', 'é', 'è', 'í', 'ì', 'ó', 'ò', 'ú', 'ù', 'Ñ', 'Ç', 'Ş', 'β', '¡', 'Ĳ', 'â', 'ä', 'ê',
    'ë', 'î', 'ï', 'ô', 'ö', 'û', 'ü', 'ñ', 'ç', 'ş', 'ǧ', 'ı', 'ĳ', 'ª', 'α', '©', '‰', 'Ǧ', 'ě',
    'ň', 'ő', 'π', '€', '£', '$', '←', '↑', '→', '↓', 'º', '¹', '²', '³', '±', 'İ', 'ń', 'ű', 'µ',
    '¿', '÷', '°', '¼', '½', '¾', '§', 'Á', 'À', 'É', 'È', 'Í', 'Ì', 'Ó', 'Ò', 'Ú', 'Ù', 'Ř', 'Č',
    'Š', 'Ž', 'Ð', 'Ŀ', 'Â', 'Ä', 'Ê', 'Ë', 'Î', 'Ï', 'Ô', 'Ö', 'Û', 'Ü', 'ř', 'č', 'š', 'ž', 'đ',
    'ŀ', 'Ã', 'Å', 'Æ', 'Œ', 'ŷ', 'Ý', 'Õ', 'Ø', 'Þ', 'Ŋ', 'Ŕ', 'Ć', 'Ś', 'Ź', 'Ŧ', 'ð', 'ã', 'å',
    'æ', 'œ', 'ŵ', 'ý', 'õ', 'ø', 'þ', 'ŋ', 'ŕ', 'ć', 'ś', 'ź', 'ŧ', ' ',
];

/// Decode the 16-bit programme item number: day (5 bits), hour (5 bits),
/// minute (6 bits).  Zero means "no PIN".
fn decode_programme_item(pin: u16) -> Option<RdsProgrammeItem> {
    if pin == 0 {
        return None;
    }
    let day = ((pin >> 11) & 0x1f) as u8;
    let hour = ((pin >> 6) & 0x1f) as u8;
    let minute = (pin & 0x3f) as u8;
    if (1..=31).contains(&day) && hour <= 24 && minute <= 59 {
        Some(RdsProgrammeItem { day, hour, minute })
    } else {
        None
    }
}

/// Translate one RDS character-set byte to Unicode.
fn rds_char(b: u8) -> char {
    match b {
        0x0a => '\n',
        0x0d => '\r',
        0x1f => '\u{00AD}', // soft hyphen
        0x24 => '¤',
        0x5e => '―',
        0x60 => '‖',
        0x7e => '¯',
        0x20..=0x7d => b as char,
        0x7f => ' ',
        0x80..=0xff => RDS_HIGH[(b - 0x80) as usize],
        _ => ' ',
    }
}

/// Text buffers keep the raw RDS code bytes; translation happens when the
/// string is built so multi-byte accents are not lost.
fn text_char(b: u8) -> u8 {
    b
}

/// Build a display string, optionally stopping at the RadioText CR
/// terminator, and trimming trailing padding.
fn decode_text(bytes: &[u8], stop_at_cr: bool) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if stop_at_cr && (b == b'\r' || b == 0) {
            break;
        }
        out.push(if b == 0 || b == b'\r' {
            ' '
        } else {
            rds_char(b)
        });
    }
    out.trim_end_matches(|c: char| c == ' ' || c == '\u{0}' || c == '\r')
        .to_string()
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
    /// Smoothed squared baseband; its argument is twice the residual carrier
    /// phase, independent of the BPSK data sign.
    phase_avg: Complex32,
    phase_alpha: f32,
    pipelines: Vec<Pipeline>,
    best: usize,
}

impl RdsDecoder {
    pub fn new(fs: f32) -> Self {
        let lp_alpha = 1.0 - (-2.0 * std::f32::consts::PI * 2400.0 / fs).exp();
        let phase_alpha = 1.0 - (-2.0 * std::f32::consts::PI * 100.0 / fs).exp();
        // Eight sample-clock phases spread over one RDS symbol (not one
        // sample), times both biphase pair parities.  Without the symbol-wide
        // spread the bank can start too close to a bit transition, and
        // without the parity hypothesis it can lock onto the wrong half of
        // every biphase pair.
        let mut pipelines = Vec::with_capacity(16);
        for i in 0..8 {
            let phase = 1.0 - i as f64 / 8.0;
            pipelines.push(Pipeline::new(phase));
            pipelines.push(Pipeline::with_parity(phase, true));
        }
        Self {
            fs: fs as f64,
            lp: Complex32::new(0.0, 0.0),
            lp_alpha,
            phase_avg: Complex32::new(0.0, 0.0),
            phase_alpha,
            pipelines,
            best: 0,
        }
    }

    pub fn reset(&mut self) {
        self.lp = Complex32::new(0.0, 0.0);
        self.phase_avg = Complex32::new(0.0, 0.0);
        for p in &mut self.pipelines {
            let phase = p.phase;
            let skip_first = p.skip_first;
            *p = Pipeline::with_parity(phase, skip_first);
        }
    }

    /// Feed one real MPX sample and the coherent 57 kHz carrier (the pilot
    /// cubed).  Kept for callers that have already taken the real part.
    pub fn process(&mut self, mpx: f32, carrier_57k: Complex32) {
        self.process_complex(Complex32::new(mpx, 0.0), carrier_57k);
    }

    /// Feed one complex RDS baseband sample and the coherent 57 kHz carrier
    /// (the pilot cubed).
    ///
    /// The WFM demodulator mixes 57 kHz to DC, so `mpx` is the complex RDS
    /// baseband and `carrier_57k` is the DC phasor obtained by cubing the
    /// recovered 19 kHz pilot.  Both I and Q carry information until this
    /// coherent mixdown.  A slow squaring loop removes any remaining fixed
    /// carrier phase (for example a quadrature-locked RDS subcarrier).
    pub fn process_complex(&mut self, mpx: Complex32, carrier_57k: Complex32) {
        let mixed = mpx * carrier_57k.conj();
        self.lp += (mixed - self.lp) * self.lp_alpha;
        self.phase_avg += (self.lp * self.lp - self.phase_avg) * self.phase_alpha;
        let aligned = if self.phase_avg.norm_sqr() > 1e-20 {
            let phase = 0.5 * self.phase_avg.arg();
            self.lp * Complex32::from_polar(1.0, -phase)
        } else {
            self.lp
        };
        let sign = aligned.re >= 0.0;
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
            let bp = &self.pipelines[best];
            if (p.data.synced && !bp.data.synced)
                || (p.data.synced == bp.data.synced && p.group_count > bp.group_count)
            {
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
        self.data().pty_name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a 26-bit block: 16 information bits + 10 check bits carrying the
    /// requested offset word.
    fn make_block(info: u16, offset: Offset) -> u32 {
        let raw = (info as u32) << 10;
        let check = syndrome(raw) ^ offset.syndrome();
        raw | check as u32
    }

    fn block_b(group: u8, version: u8, tp: bool, pty: u8, low: u16) -> u16 {
        ((group as u16) << 12)
            | ((version as u16) << 11)
            | ((tp as u16) << 10)
            | (((pty & 0x1f) as u16) << 5)
            | (low & 0x1f)
    }

    fn feed_blocks(sync: &mut BlockSync, blocks: &[(u16, Offset)]) -> Vec<[Option<u16>; 4]> {
        let mut out = Vec::new();
        for &(info, offset) in blocks {
            let block = make_block(info, offset);
            for bit in (0..BLOCK_BITS).rev() {
                if let Some(group) = sync.push_bit((block >> bit) & 1 != 0) {
                    out.push(group);
                }
            }
        }
        out
    }

    fn feed_group(pipeline: &mut Pipeline, blocks: &[(u16, Offset)]) -> Vec<[Option<u16>; 4]> {
        let raw: Vec<u32> = blocks
            .iter()
            .map(|&(info, offset)| make_block(info, offset))
            .collect();
        feed_raw_group(pipeline, &raw)
    }

    fn feed_raw_group(pipeline: &mut Pipeline, blocks: &[u32]) -> Vec<[Option<u16>; 4]> {
        let mut out = Vec::new();
        for &block in blocks {
            for bit in (0..BLOCK_BITS).rev() {
                let group = pipeline.sync.push_bit((block >> bit) & 1 != 0);
                if let Some(group) = group {
                    pipeline.data.synced = true;
                    pipeline.group_count += 1;
                    pipeline.data.groups += 1;
                    pipeline.parse_group(group);
                    out.push(group);
                }
            }
        }
        out
    }

    fn group0(
        pi: u16,
        segment: u8,
        ps: &[u8; 2],
        af: Option<(u8, u8)>,
        di: bool,
    ) -> Vec<(u16, Offset)> {
        let mut c = 0;
        if let Some((af1, af2)) = af {
            c = ((af1 as u16) << 8) | af2 as u16;
        }
        vec![
            (pi, Offset::A),
            (
                block_b(0, 0, true, 10, (di as u16) << 2 | segment as u16),
                Offset::B,
            ),
            (c, Offset::C),
            (((ps[0] as u16) << 8) | ps[1] as u16, Offset::D),
        ]
    }

    #[test]
    fn syndrome_zero() {
        assert_eq!(syndrome(0), 0);
    }

    #[test]
    fn mjd_epoch() {
        assert_eq!(mjd_to_date(0), (1858, 11, 17));
    }

    #[test]
    fn make_block_syndromes_match_offsets() {
        for offset in [Offset::A, Offset::B, Offset::C, Offset::CPrime, Offset::D] {
            assert_eq!(syndrome(make_block(0x1234, offset)), offset.syndrome());
        }
    }

    #[test]
    fn sync_acquires_at_block_b() {
        // Start in the middle of a group so the first candidate is block B.
        let blocks = [
            (block_b(0, 0, true, 10, 0), Offset::B),
            (0, Offset::C),
            (((b'A' as u16) << 8) | b'B' as u16, Offset::D),
            (0x4242, Offset::A),
            (block_b(0, 0, true, 10, 1), Offset::B),
            (0, Offset::C),
            (((b'C' as u16) << 8) | b'D' as u16, Offset::D),
        ];
        let mut sync = BlockSync::new();
        let groups = feed_blocks(&mut sync, &blocks);
        assert!(sync.synced);
        assert!(sync.confirmed);
        assert!(groups.iter().any(|g| g[0] == Some(0x4242)));
        assert!(groups
            .iter()
            .any(|g| g[3] == Some((b'C' as u16) << 8 | b'D' as u16)));
    }

    #[test]
    fn two_bit_burst_is_corrected() {
        let mut blocks: Vec<u32> = group0(0x1234, 2, b"EF", Some((95, 100)), false)
            .iter()
            .map(|&(info, offset)| make_block(info, offset))
            .collect();
        // Adjacent two-bit error in block D, and a single-bit error in C.
        blocks[3] ^= 0b11 << 7;
        blocks[2] ^= 1 << 14;

        let mut pipeline = Pipeline::new(0.0);
        let groups = feed_raw_group(&mut pipeline, &blocks);
        assert!(!groups.is_empty());
        // Complete the remaining PS segments so the name is emitted.
        feed_group(&mut pipeline, &group0(0x1234, 0, b"TE", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 1, b"ST", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 3, b"  ", None, false));
        assert_eq!(pipeline.data.pi, 0x1234);
        assert_eq!(pipeline.data.af, vec![95, 100]);
        assert_eq!(pipeline.data.ps, "TESTEF");
    }

    #[test]
    fn bad_block_keeps_pi_and_sync() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group0(0x1234, 0, b"AB", None, false));
        assert_eq!(pipeline.data.pi, 0x1234);

        // Corrupt block A beyond the burst-correction capability.  The group
        // must still be usable and the previous PI retained.
        let mut blocks: Vec<u32> = group0(0x9999, 1, b"CD", None, false)
            .iter()
            .map(|&(info, offset)| make_block(info, offset))
            .collect();
        blocks[0] ^= (1 << 2) | (1 << 9) | (1 << 16);
        assert!(correct_block(blocks[0], Offset::A).is_none());

        let groups = feed_raw_group(&mut pipeline, &blocks);
        assert!(!groups.is_empty());
        feed_group(&mut pipeline, &group0(0x1234, 2, b"EF", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 3, b"GH", None, false));
        assert_eq!(pipeline.data.pi, 0x1234);
        assert_eq!(pipeline.data.ps, "ABCDEFGH");
    }

    #[test]
    fn ps_completes_with_high_byte_first() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(
            &mut pipeline,
            &group0(0x1234, 0, b"TE", Some((95, 100)), false),
        );
        feed_group(&mut pipeline, &group0(0x1234, 1, b"ST", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 2, b"FM", None, true));
        feed_group(&mut pipeline, &group0(0x1234, 3, b"  ", None, false));
        assert_eq!(pipeline.data.ps, "TESTFM");
        assert_eq!(pipeline.data.di, 0b0010); // d1 from segment 2
        assert_eq!(pipeline.data.af, vec![95, 100]);
        assert_eq!(pipeline.data.af_frequencies_mhz(), vec![97.0, 97.5]);
        assert!(pipeline.data.tp);
        assert_eq!(pipeline.data.pty, 10);
        assert_eq!(pipeline.data.last_group, Some(0));
    }

    #[test]
    fn af_ignores_special_codes() {
        let mut pipeline = Pipeline::new(0.0);
        let group = vec![
            (0x1234, Offset::A),
            (block_b(0, 0, false, 0, 0), Offset::B),
            // 205 filler, 224 no-AF, 225 AF-count, 250 LF/MF marker and one
            // real code.
            ((205u16 << 8) | 224, Offset::C),
            (0, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.af_count, Some(0));
        assert!(!pipeline.data.af_method_b);
        let group = vec![
            (0x1234, Offset::A),
            (block_b(0, 0, false, 0, 0), Offset::B),
            ((225u16 << 8) | 250, Offset::C),
            (0, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert!(pipeline.data.af_method_b);
        assert_eq!(pipeline.data.af_count, Some(1));
        assert!(pipeline.data.af_lf_mf);
        let group = vec![
            (0x1234, Offset::A),
            (block_b(0, 0, false, 0, 0), Offset::B),
            ((1u16 << 8) | 2, Offset::C),
            (0, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.af, vec![1, 2]);
        assert_eq!(pipeline.data.af_frequencies_mhz(), vec![87.6, 87.7]);
    }

    #[test]
    fn ta_and_ms_flags_decode() {
        let mut pipeline = Pipeline::new(0.0);
        let group = vec![
            (0x1234, Offset::A),
            // TA = 1, M/S = 1 (music), DI = 0, segment 0.
            (block_b(0, 0, true, 10, (1 << 4) | (1 << 3)), Offset::B),
            (0, Offset::C),
            (((b'A' as u16) << 8) | b'B' as u16, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert!(pipeline.data.ta);
        assert!(pipeline.data.ms);

        let group = vec![
            (0x1234, Offset::A),
            (block_b(0, 0, true, 10, 0), Offset::B),
            (0, Offset::C),
            (0, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert!(!pipeline.data.ta);
        assert!(!pipeline.data.ms);
    }

    fn group2a(pi: u16, ab: bool, segment: u8, text: &[u8; 4]) -> Vec<(u16, Offset)> {
        vec![
            (pi, Offset::A),
            (
                block_b(2, 0, false, 0, ((ab as u16) << 4) | segment as u16),
                Offset::B,
            ),
            (((text[0] as u16) << 8) | text[1] as u16, Offset::C),
            (((text[2] as u16) << 8) | text[3] as u16, Offset::D),
        ]
    }

    #[test]
    fn radiotext_2a_persists_and_stops_at_cr() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group2a(0x1234, false, 0, b"HELL"));
        feed_group(&mut pipeline, &group2a(0x1234, false, 1, b"O RD"));
        feed_group(&mut pipeline, &group2a(0x1234, false, 2, b"S\rXX"));
        assert_eq!(pipeline.data.rt, "HELLO RDS");

        // A/B flag change starts a new message and must not retain old text.
        feed_group(&mut pipeline, &group2a(0x1234, true, 0, b"NEW "));
        assert_eq!(pipeline.data.rt, "NEW");
    }

    #[test]
    fn radiotext_2b_uses_only_block_d() {
        let mut pipeline = Pipeline::new(0.0);
        let text = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
        for segment in 0..16u8 {
            let pair = [text[segment as usize * 2], text[segment as usize * 2 + 1]];
            // Block C is PI for 2B and must not be mistaken for text.
            let group = vec![
                (0x1234, Offset::A),
                (block_b(2, 1, false, 0, segment as u16), Offset::B),
                (0xdead, Offset::CPrime),
                (((pair[0] as u16) << 8) | pair[1] as u16, Offset::D),
            ];
            feed_group(&mut pipeline, &group);
        }
        assert_eq!(pipeline.data.rt, "0123456789ABCDEFGHIJKLMNOPQRSTUV");
    }

    #[test]
    fn radiotext_out_of_order_segments_are_kept() {
        let mut pipeline = Pipeline::new(0.0);
        for segment in (0..4u8).rev() {
            let text = match segment {
                0 => *b"ABCD",
                1 => *b"EFGH",
                2 => *b"IJKL",
                3 => *b"MNOP",
                _ => unreachable!(),
            };
            feed_group(&mut pipeline, &group2a(0x1234, false, segment, &text));
        }
        assert_eq!(pipeline.data.rt, "ABCDEFGHIJKLMNOP");
    }

    fn group4a(pi: u16, mjd: u32, hour: u8, minute: u8, offset: i8) -> Vec<(u16, Offset)> {
        let b_low = ((mjd >> 15) & 0x3) as u16;
        let c = (((mjd & 0x7fff) as u16) << 1) | ((hour >> 4) as u16 & 1);
        let magnitude = offset.unsigned_abs() as u16 & 0x1f;
        let sign = if offset < 0 { 0x20 } else { 0 };
        let d = (((hour as u16) & 0x0f) << 12) | ((minute as u16) << 6) | sign | magnitude;
        vec![
            (pi, Offset::A),
            (block_b(4, 0, false, 0, b_low), Offset::B),
            (c, Offset::C),
            (d, Offset::D),
        ]
    }

    #[test]
    fn clock_4a_decodes_date_time_and_signed_offset() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group4a(0x1234, 40587, 13, 45, -4));
        let clock = pipeline.data.clock.expect("clock");
        assert_eq!(
            clock,
            RdsClock {
                year: 1970,
                month: 1,
                day: 1,
                hour: 13,
                minute: 45,
                offset_half_hours: -4,
            }
        );

        feed_group(&mut pipeline, &group4a(0x1234, 40587, 13, 45, 4));
        assert_eq!(pipeline.data.clock.unwrap().offset_half_hours, 4);
    }

    #[test]
    fn clock_4a_rejects_invalid_time() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group4a(0x1234, 40587, 24, 45, 0));
        assert!(pipeline.data.clock.is_none());
    }

    #[test]
    fn pi_falls_back_to_c_prime_for_version_b() {
        let mut pipeline = Pipeline::new(0.0);
        // Block A is uncorrectable; 0B carries the PI in block C'.
        let blocks = vec![
            (0x0000, Offset::A),
            (block_b(0, 1, false, 0, 0), Offset::B),
            (0x4321, Offset::CPrime),
            (((b'A' as u16) << 8) | b'B' as u16, Offset::D),
        ];
        // Corrupt A with an uncorrectable pattern.
        let (info, offset) = blocks[0];
        let mut block = make_block(info, offset);
        block ^= (1 << 1) | (1 << 8) | (1 << 15);
        assert!(correct_block(block, Offset::A).is_none());
        let mut raw: Vec<u32> = blocks[1..]
            .iter()
            .map(|&(info, offset)| make_block(info, offset))
            .collect();
        raw.insert(0, block);
        feed_raw_group(&mut pipeline, &raw);
        assert_eq!(pipeline.data.pi, 0x4321);
    }

    #[test]
    fn ptyn_and_ecc_decode() {
        let mut pipeline = Pipeline::new(0.0);
        let group = vec![
            (0x1234, Offset::A),
            (block_b(1, 0, false, 0, 0), Offset::B),
            (0x00e1, Offset::C),
            (0x1234, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.ecc, Some(0xe1));

        let group = vec![
            (0x1234, Offset::A),
            (block_b(10, 0, false, 0, 0), Offset::B),
            (((b'S' as u16) << 8) | b'P' as u16, Offset::C),
            (((b'O' as u16) << 8) | b'R' as u16, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        let group = vec![
            (0x1234, Offset::A),
            (block_b(10, 0, false, 0, 1), Offset::B),
            (((b'T' as u16) << 8) | b'S' as u16, Offset::C),
            (b' ' as u16, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.ptyn, "SPORTS");
    }

    #[test]
    fn group1_pin_and_language_decode() {
        let mut pipeline = Pipeline::new(0.0);
        // Slow-labelling variant 3: block C low byte is the language code.
        let language = 0x05u16;
        let c = (3u16 << 12) | language;
        // PIN: day 12, hour 13, minute 45.
        let pin = (12u16 << 11) | (13u16 << 6) | 45;
        let group = vec![
            (0x1234, Offset::A),
            (block_b(1, 0, false, 0, 0), Offset::B),
            (c, Offset::C),
            (pin, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.language, Some(language as u8));
        assert_eq!(
            pipeline.data.pin,
            Some(RdsProgrammeItem {
                day: 12,
                hour: 13,
                minute: 45,
            })
        );

        // PIN 0 means "no programme item number".
        let group = vec![
            (0x1234, Offset::A),
            (block_b(1, 0, false, 0, 0), Offset::B),
            (c, Offset::C),
            (0, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert!(pipeline.data.pin.is_none());
    }

    #[test]
    fn accented_charset_translates() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group0(0x1234, 0, b"\x80\x81", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 1, b"\x24\x7e", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 2, b"  ", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 3, b"  ", None, false));
        assert_eq!(pipeline.data.ps, "áà¤¯");
        assert_eq!(rds_char(0x9d), 'ǧ');
        assert_eq!(rds_char(0x7e), '¯');
        assert_eq!(rds_char(0x0d), '\r');
    }

    #[test]
    fn eon_14a_decodes_ps_and_mapped_af() {
        let mut pipeline = Pipeline::new(0.0);
        for (variant, ps) in [b"OT", b"HE", b"R ", b"  "].iter().enumerate() {
            let group = vec![
                (0x1234, Offset::A),
                // Bit 4 is the other network's TP flag.
                (
                    block_b(14, 0, false, 0, (1 << 4) | variant as u16),
                    Offset::B,
                ),
                (((ps[0] as u16) << 8) | ps[1] as u16, Offset::C),
                (0x4321, Offset::D),
            ];
            feed_group(&mut pipeline, &group);
        }
        let group = vec![
            (0x1234, Offset::A),
            (block_b(14, 0, false, 0, (1 << 4) | 4), Offset::B),
            ((95u16 << 8) | 100, Offset::C),
            (0x4321, Offset::D),
        ];
        feed_group(&mut pipeline, &group);

        assert_eq!(pipeline.data.eon.len(), 1);
        let eon = &pipeline.data.eon[0];
        assert_eq!(eon.pi, 0x4321);
        assert!(eon.tp);
        assert_eq!(eon.ps, "OTHER");
        assert_eq!(eon.af, vec![95, 100]);
        assert_eq!(eon.af_frequencies_mhz(), vec![97.0, 97.5]);

        // A new station clears accumulated EON state.
        feed_group(&mut pipeline, &group0(0x9999, 0, b"AB", None, false));
        assert!(pipeline.data.eon.is_empty());
    }

    #[test]
    fn eon_14a_decodes_remaining_variants() {
        let mut pipeline = Pipeline::new(0.0);
        let feed_variant = |pipeline: &mut Pipeline, variant: u16, c: u16| {
            let group = vec![
                (0x1234, Offset::A),
                (block_b(14, 0, false, 0, (1 << 4) | variant), Offset::B),
                (c, Offset::C),
                (0x4321, Offset::D),
            ];
            feed_group(pipeline, &group);
        };

        feed_variant(&mut pipeline, 5, 95);
        feed_variant(&mut pipeline, 6, 100);
        feed_variant(&mut pipeline, 12, 0x8123);
        feed_variant(&mut pipeline, 13, (5u16 << 11) | 1);
        let pin = (12u16 << 11) | (13u16 << 6) | 45;
        feed_variant(&mut pipeline, 14, pin);
        feed_variant(&mut pipeline, 15, 0xbeef);

        assert_eq!(pipeline.data.eon.len(), 1);
        let eon = &pipeline.data.eon[0];
        assert_eq!(eon.mapped_frequencies, vec![95, 100]);
        assert_eq!(eon.mapped_frequencies_mhz(), vec![97.0, 97.5]);
        assert!(eon.has_linkage);
        assert_eq!(eon.linkage_set, Some(0x123));
        assert_eq!(eon.pty, Some(5));
        assert_eq!(eon.pty_name(), "Education");
        assert!(eon.ta);
        assert_eq!(
            eon.pin,
            Some(RdsProgrammeItem {
                day: 12,
                hour: 13,
                minute: 45,
            })
        );
        assert_eq!(eon.broadcaster_data, Some(0xbeef));
    }

    #[test]
    fn oda_3a_registers_group_and_captures_data() {
        let mut pipeline = Pipeline::new(0.0);
        // 3A: assign group 11A (type code 22) to application 0x4BD7.
        let group = vec![
            (0x1234, Offset::A),
            (block_b(3, 0, false, 0, 22), Offset::B),
            (0x1234, Offset::C),
            (0x4bd7, Offset::D),
        ];
        feed_group(&mut pipeline, &group);

        assert_eq!(pipeline.data.oda.len(), 1);
        let oda = &pipeline.data.oda[0];
        assert_eq!(oda.group, 22);
        assert_eq!(oda.app_id, 0x4bd7);
        assert_eq!(oda.message, 0x1234);
        assert!(oda.last_data.is_none());
        assert_eq!(pipeline.data.oda_app_for(22), Some(0x4bd7));

        // A later 11A group records its raw ODA payload.
        let group = vec![
            (0x1234, Offset::A),
            (block_b(11, 0, false, 0, 0x1f), Offset::B),
            (0xabcd, Offset::C),
            (0xef01, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        let data = pipeline.data.oda[0].last_data.as_ref().unwrap();
        assert_eq!(data.block_b, block_b(11, 0, false, 0, 0x1f));
        assert_eq!(data.block_c, Some(0xabcd));
        assert_eq!(data.block_d, Some(0xef01));

        // Re-registering the same group updates the assignment and keeps data.
        let group = vec![
            (0x1234, Offset::A),
            (block_b(3, 0, false, 0, 22), Offset::B),
            (0x5678, Offset::C),
            (0x1234, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.oda[0].app_id, 0x1234);
        assert_eq!(pipeline.data.oda[0].message, 0x5678);
        assert!(pipeline.data.oda[0].last_data.is_some());

        // New PI clears the ODA registry.
        feed_group(&mut pipeline, &group0(0x9999, 0, b"AB", None, false));
        assert!(pipeline.data.oda.is_empty());
    }

    #[test]
    fn reset_station_clears_text_on_pi_change() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(
            &mut pipeline,
            &group0(0x1234, 0, b"AB", Some((95, 100)), false),
        );
        feed_group(&mut pipeline, &group0(0x1234, 1, b"CD", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 2, b"EF", None, false));
        feed_group(&mut pipeline, &group0(0x1234, 3, b"GH", None, false));
        assert_eq!(pipeline.data.ps, "ABCDEFGH");
        feed_group(&mut pipeline, &group0(0x4321, 0, b"XY", None, false));
        assert_eq!(pipeline.data.pi, 0x4321);
        assert!(pipeline.data.ps.is_empty());
        assert!(pipeline.data.af.is_empty());
        assert_eq!(pipeline.data.di, 0);
    }
}
