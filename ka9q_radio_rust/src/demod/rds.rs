//! RDS (Radio Data System) decoder.
//!
//! The decoder recovers the 57 kHz BPSK subcarrier using the coherent
//! reference supplied by the WFM demodulator (the cubed 19 kHz pilot),
//! slices the 2375 baud biphase symbols with several timing phases, and
//! searches for the four-block group sync words using the RDS (26,16) BCH
//! syndrome.  Once synced it extracts PI, PTY, TP, PS, RadioText,
//! alternative frequencies (including AF Method B regional pairs and the
//! region-1/3 9 kHz and region-2 10 kHz LF/MF code tables), decoder
//! identification bits, the 4A clock group and the 3A Open Data Application
//! registry.  AF lists and ODA registrations persist across group cycles and
//! expire when they are no longer refreshed, either by RDS group count or,
//! when a wall-clock source is injected, by elapsed time.  RadioText Plus
//! (RT+) tags are decoded from their ODA group and can be resolved against
//! the current RadioText message, and the Alert-C fields of TMC group 8A are
//! decoded (event, location, extent, direction, diversion and
//! duration/persistence) with multi-group optional-content framing.  TMC
//! system information from the 3A ODA registration (LTN, service ID, scope,
//! LTCC/LTECC), tuning information carried in 8A (service-provider name and
//! other networks), encryption administration groups and the conditional
//! access state are tracked as well.  Event codes from a built-in ISO 14819-2
//! subset resolve to descriptions, urgency and update classes, optional-content
//! labels resolve to human-readable values, and location codes classify as
//! points, special values or references to another location table.
//!
//! Group sync follows the block offset words rather than assuming a group
//! always starts at block A.  Every block is checked individually, short
//! error bursts are corrected, and bad blocks are carried as missing so a
//! single corrupt block does not throw away the surrounding group.

use std::collections::{HashMap, HashSet};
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
/// Longest alternative-frequency list the standard allows.
const MAX_AF_CODES: usize = 25;
/// AF list cycles an entry may miss before it is dropped.
const AF_EXPIRY_CYCLES: u64 = 3;
/// Fallback AF age in RDS groups (about three minutes at 11.4 groups/s).
/// This also expires entries from lists that are never repeated.
const AF_EXPIRY_GROUPS: u64 = 2_000;
/// ODA registrations older than this many RDS groups are considered stale
/// (about seven minutes at 11.4 groups/s).
const ODA_EXPIRY_GROUPS: u64 = 5_000;
/// AF age in milliseconds used when a wall-clock source is injected.  It
/// matches the group-count fallback (about three minutes).
const AF_EXPIRY_MS: u64 = 180_000;
/// ODA age in milliseconds used when a wall-clock source is injected.  It
/// matches the group-count fallback (about seven minutes).
const ODA_EXPIRY_MS: u64 = 420_000;
/// Group type code for 3A (applications identification for ODA).
const GROUP_3A: u8 = 6;
/// Group type code for 8A, the group TMC (Alert-C) is normally carried in.
const GROUP_8A: u8 = 16;
/// Longest TMC multi-group message the standard allows (two to five groups).
const MAX_TMC_GROUPS: usize = 5;
/// Open Data Application identification for RadioText Plus (RT+).
pub const ODA_RT_PLUS: u16 = 0x4bd7;
/// Open Data Application identification for RDS-TMC (Alert-C).
pub const ODA_TMC: u16 = 0xcd46;
/// ALERT-C null event, used with location [`TMC_LOCATION_NONE`].
pub const TMC_EVENT_NULL: u16 = 2047;
/// ALERT-C location code meaning "no location".
pub const TMC_LOCATION_NONE: u16 = 0xffff;
/// ALERT-C location code addressing every location ("all locations").
pub const TMC_LOCATION_EVERYBODY: u16 = 0xfffd;
/// ALERT-C location code for a silent message.
pub const TMC_LOCATION_SILENT: u16 = 0xfffe;
/// Highest ordinary location code in one location table (ISO 14819-3).
pub const TMC_LOCATION_MAX_POINT: u16 = 63_487;
/// Top six bits set mark a reference to another location table.
const TMC_LOCATION_FOREIGN_MASK: u16 = 0xfc00;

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

/// Programme type name for a PTY code, using the same table as the decoder.
pub fn pty_name(code: u8) -> &'static str {
    PTY_NAMES.get(code as usize).copied().unwrap_or("None")
}

/// Frequency band used by an alternative-frequency code (EN 50067 3.2.1.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AfBand {
    /// FM band, AF codes 1..=204 (87.6..=107.9 MHz).
    #[default]
    Fm,
    /// LF/MF bands, AF codes 1..=135 after an LF/MF marker (code 250),
    /// using the ITU region-1/3 9 kHz raster.
    LfMf,
    /// LF/MF bands using the ITU region-2 10 kHz raster: MF codes 17..=133
    /// (540..=1700 kHz).  The region-2 table has no LF codes.
    LfMfRegion2,
}

/// Region used to interpret new LF/MF alternative-frequency codes.
///
/// The AF code table for LF/MF depends on the ITU region.  Regions 1 and 3
/// (Europe, Africa, Asia and Oceania) use a 9 kHz raster; region 2 (the
/// Americas) uses a 10 kHz raster.  Already-captured [`AfCode`] entries keep
/// the table they were received with, so changing the region never
/// reinterprets an existing list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AfRegion {
    /// ITU regions 1 and 3: 9 kHz LF/MF raster (EN 50067 Table 3).
    #[default]
    Region1,
    /// ITU region 2: 10 kHz MF raster, codes 17..=133 (NRSC-4 Table 12b).
    Region2,
}

/// One alternative-frequency code together with the band it was coded in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AfCode {
    pub code: u8,
    pub band: AfBand,
}

impl AfCode {
    /// Carrier frequency in kHz using the AF code tables, or `None` for an
    /// unassigned code.
    pub fn frequency_khz(self) -> Option<u32> {
        match self.band {
            AfBand::Fm if (1..=204).contains(&self.code) => Some(87_500 + 100 * self.code as u32),
            // LF: code 1 = 153 kHz, code 15 = 279 kHz, 9 kHz spacing.
            AfBand::LfMf if (1..=15).contains(&self.code) => Some(144 + 9 * self.code as u32),
            // MF: code 16 = 531 kHz, code 135 = 1602 kHz, 9 kHz spacing.
            AfBand::LfMf if (16..=135).contains(&self.code) => {
                Some(522 + 9 * (self.code as u32 - 15))
            }
            // Region 2: code 17 = 540 kHz, code 133 = 1700 kHz, 10 kHz
            // spacing.  LF codes and 16/134/135 are unassigned there.
            AfBand::LfMfRegion2 if (17..=133).contains(&self.code) => {
                Some(370 + 10 * self.code as u32)
            }
            _ => None,
        }
    }

    /// Carrier frequency in MHz.
    pub fn frequency_mhz(self) -> Option<f32> {
        self.frequency_khz().map(|khz| khz as f32 / 1000.0)
    }

    fn matches_mhz(self, mhz: f32) -> bool {
        let khz = (mhz * 1000.0).round();
        khz >= 0.0 && self.frequency_khz() == Some(khz as u32)
    }
}

/// How an alternative frequency relates to the programme being received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfRole {
    /// AF Method B pair transmitted in ascending order: the paired
    /// alternative carries the same programme as the tuned transmitter.
    SameProgramme,
    /// AF Method B pair transmitted in descending order: the paired
    /// alternative carries a regional variant.
    RegionalVariant,
    /// Method A entry, or a list that could not be resolved to Method B
    /// pairs.
    Unpaired,
}

/// One resolved AF Method B pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AfPair {
    /// Frequency of the tuned transmitter repeated in this pair.
    pub tuned: AfCode,
    /// The frequency paired with [`AfPair::tuned`].
    pub alternative: AfCode,
    pub role: AfRole,
}

/// One alternative-frequency candidate tagged relative to the tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AfAlternative {
    pub code: AfCode,
    pub role: AfRole,
}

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
    /// Alternative-frequency codes in transmission order, with the band
    /// taken from an LF/MF marker when present.  Method B lists keep their
    /// repeated tuned frequency so the pairs can be reconstructed.  Entries
    /// persist across list cycles and are kept at the end of the list until
    /// they expire; [`RdsData::af_count`] gives the length of the current
    /// Method B list.  Use [`RdsData::af_codes`],
    /// [`RdsData::af_frequencies_mhz`] or [`RdsData::af_alternatives`] for
    /// deduplicated views.
    pub af: Vec<AfCode>,
    /// True once an AF Method B list header (AF count or LF/MF marker) is seen.
    pub af_method_b: bool,
    /// Number of AFs advertised by an AF Method B header (1..=25).
    pub af_count: Option<u8>,
    /// True when the AF Method B list says LF/MF frequencies follow.
    pub af_lf_mf: bool,
    /// Region used to decode newly received LF/MF AF codes.  Existing
    /// entries keep the band they were captured with.
    pub af_region: AfRegion,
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
    /// Latest RadioText Plus (RT+) tags from an ODA group registered to
    /// [`ODA_RT_PLUS`].
    pub rt_plus: Option<RtPlus>,
    /// Last TMC (Alert-C) user message decoded from group 8A.
    pub tmc: Option<TmcMessage>,
    /// Optional-content fields from the most recently completed TMC
    /// multi-group message.
    pub tmc_fields: Vec<TmcField>,
    /// TMC service/system information collected from 3A, 8A tuning and
    /// encryption administration groups.
    pub tmc_system: Option<TmcSystemInfo>,
    pub synced: bool,
    pub clock: Option<RdsClock>,
    pub last_group: Option<u8>,
    pub groups: u64,
    /// Frequency the receiver is tuned to in MHz, when known.  AF Method B
    /// pairs are resolved relative to this frequency.
    pub tuned_frequency_mhz: Option<f32>,
}

impl RdsData {
    pub fn pty_name(&self) -> &'static str {
        pty_name(self.pty)
    }

    /// Alternative-frequency channel codes in transmission order.
    pub fn af_codes(&self) -> Vec<u8> {
        self.af.iter().map(|code| code.code).collect()
    }

    /// Decode the stored AF codes to kHz, deduplicated and in list order.
    pub fn af_frequencies_khz(&self) -> Vec<u32> {
        let mut out = Vec::new();
        for code in &self.af {
            if let Some(khz) = code.frequency_khz() {
                if !out.contains(&khz) {
                    out.push(khz);
                }
            }
        }
        out
    }

    /// Decode the stored AF codes to MHz, deduplicated and in list order.
    pub fn af_frequencies_mhz(&self) -> Vec<f32> {
        self.af_frequencies_khz()
            .into_iter()
            .map(|khz| khz as f32 / 1000.0)
            .collect()
    }

    /// Resolve the stored AF Method B list into (tuned, alternative) pairs.
    /// The list's first frequency is the tuned transmitter (EN 50067
    /// 3.2.1.6.3); an ascending pair carries the same programme while a
    /// descending pair carries a regional variant.
    pub fn af_method_b_pairs(&self) -> Vec<AfPair> {
        let Some(tuned) = self.af.first().copied() else {
            return Vec::new();
        };
        self.af_pairs_around(tuned)
    }

    /// Same-programme alternatives from the Method B pairs, in list order.
    pub fn af_same_programme(&self) -> Vec<AfCode> {
        self.af_method_b_pairs()
            .into_iter()
            .filter(|pair| pair.role == AfRole::SameProgramme)
            .map(|pair| pair.alternative)
            .collect()
    }

    /// Regional-variant alternatives from the Method B pairs, in list order.
    pub fn af_regional_variants(&self) -> Vec<AfCode> {
        self.af_method_b_pairs()
            .into_iter()
            .filter(|pair| pair.role == AfRole::RegionalVariant)
            .map(|pair| pair.alternative)
            .collect()
    }

    /// Alternative frequencies ordered relative to the saved tuning.
    pub fn af_alternatives(&self) -> Vec<AfAlternative> {
        self.af_alternatives_for(self.tuned_frequency_mhz)
    }

    /// Alternative frequencies ordered relative to `tuned_mhz`: resolved
    /// same-programme AFs first, then regional variants, then unpaired
    /// entries.  When a supplied tuning is not the list's own tuned
    /// frequency the pairing is meaningless, so every code is returned as
    /// [`AfRole::Unpaired`].
    pub fn af_alternatives_for(&self, tuned_mhz: Option<f32>) -> Vec<AfAlternative> {
        let explicit =
            tuned_mhz.and_then(|mhz| self.af.iter().copied().find(|c| c.matches_mhz(mhz)));
        // The pairing is only meaningful when the tuned frequency is the
        // list's own first frequency; a list received on some other tuning
        // cannot be related to it without guessing.
        let relative_known = match (tuned_mhz, self.af.first()) {
            (None, _) => true,
            (Some(_), Some(list_tuned)) => explicit == Some(*list_tuned),
            (Some(_), None) => false,
        };
        let mut out: Vec<AfAlternative> = Vec::new();

        if relative_known {
            if let Some(list_tuned) = self.af.first().copied() {
                let pairs = self.af_pairs_around(list_tuned);
                if !pairs.is_empty() {
                    for role in [AfRole::SameProgramme, AfRole::RegionalVariant] {
                        for pair in pairs.iter().filter(|pair| pair.role == role) {
                            if Some(pair.alternative) == explicit
                                || out.iter().any(|entry| entry.code == pair.alternative)
                            {
                                continue;
                            }
                            out.push(AfAlternative {
                                code: pair.alternative,
                                role,
                            });
                        }
                    }
                    return out;
                }
            }
        }

        for code in &self.af {
            if Some(*code) == explicit || out.iter().any(|entry| entry.code == *code) {
                continue;
            }
            out.push(AfAlternative {
                code: *code,
                role: AfRole::Unpaired,
            });
        }
        out
    }

    fn af_pairs_around(&self, tuned: AfCode) -> Vec<AfPair> {
        // Stale Method-B entries are kept at the end of the list until they
        // expire; only the advertised count belongs to the current list.
        let len = self
            .af_count
            .map(|count| count as usize)
            .unwrap_or(self.af.len())
            .min(self.af.len());
        if !self.af_method_b || len < 3 || len % 2 == 0 {
            return Vec::new();
        }
        let mut pairs = Vec::with_capacity(len / 2);
        let mut i = 1;
        while i + 1 < len {
            let first = self.af[i];
            let second = self.af[i + 1];
            let alternative = if first == tuned {
                second
            } else if second == tuned {
                first
            } else {
                // Both entries of a Method B pair include the tuned
                // frequency; anything else is not a pair list.
                return Vec::new();
            };
            let role = match (first.frequency_khz(), second.frequency_khz()) {
                (Some(a), Some(b)) if a < b => AfRole::SameProgramme,
                (Some(a), Some(b)) if a > b => AfRole::RegionalVariant,
                _ => return Vec::new(),
            };
            pairs.push(AfPair {
                tuned,
                alternative,
                role,
            });
            i += 2;
        }
        pairs
    }

    /// ODA registration for a group type code, if any.
    pub fn oda_entry(&self, group: u8) -> Option<&OdaEntry> {
        self.oda.iter().find(|entry| entry.group == group)
    }

    /// Generic ODA payload last seen in a group assigned to an application.
    pub fn oda_payload(&self, group: u8) -> Option<&OdaPayload> {
        self.oda_entry(group)?.last_data.as_ref()
    }

    /// True when a group type code has been reassigned to an ODA.
    pub fn is_oda_group(&self, group: u8) -> bool {
        self.oda_entry(group).is_some()
    }

    /// ODA application id assigned to a group type code, if any.
    pub fn oda_app_for(&self, group: u8) -> Option<u16> {
        self.oda_entry(group).map(|entry| entry.app_id)
    }

    /// Resolve the latest RT+ tags against the current RadioText message.
    /// Returns an empty list when no tags are present or no ODA group is
    /// registered to RT+.  Tags that do not fit the current text are
    /// reported with [`RtPlusElement::text`] set to `None`.
    pub fn rt_plus_tags(&self) -> Vec<RtPlusElement> {
        self.rt_plus
            .map(|tags| tags.tagged(&self.rt))
            .unwrap_or_default()
    }

    /// First RT+ tag of a given content type that is valid for the current
    /// RadioText.
    pub fn rt_plus_tag_text(&self, content_type: u8) -> Option<String> {
        self.rt_plus_tags()
            .into_iter()
            .find(|element| element.content_type == content_type && element.is_valid())
            .and_then(|element| element.text)
    }

    /// RT+ control bits from the 3A registration, when RT+ is registered.
    pub fn rt_plus_registration(&self) -> Option<RtPlusRegistration> {
        self.oda
            .iter()
            .find_map(|entry| entry.rt_plus_registration())
    }

    /// TMC application registered on group 8A, if any.
    pub fn tmc_app(&self) -> Option<u16> {
        self.oda_app_for(GROUP_8A)
    }

    /// TMC service information collected from 3A and tuning groups.
    pub fn tmc_system_info(&self) -> Option<&TmcSystemInfo> {
        self.tmc_system.as_ref()
    }

    /// Location table number the current TMC service refers to.  When the
    /// service announced encrypted locations, the pre-encryption table number
    /// from the encryption administration group is preferred.
    pub fn tmc_location_table(&self) -> Option<u8> {
        self.tmc_system.as_ref()?.effective_location_table()
    }

    /// Resolve the TMC location table country from LTCC/LTECC, falling back
    /// to the station's PI country symbol and ECC.
    pub fn tmc_country_code(&self) -> Option<&'static str> {
        let system = self.tmc_system.as_ref()?;
        system.country_code((self.pi >> 12) as u8, self.ecc)
    }
}

/// Decode FM-only AF codes (EON mapped lists are always FM).
fn decode_fm_af_frequencies(codes: &[u8]) -> Vec<f32> {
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
        decode_fm_af_frequencies(&self.af)
    }

    pub fn mapped_frequencies_mhz(&self) -> Vec<f32> {
        decode_fm_af_frequencies(&self.mapped_frequencies)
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
    /// Application-specific message bits from block C of the 3A group.
    pub message: u16,
    pub last_data: Option<OdaPayload>,
}

impl OdaEntry {
    /// Last raw payload captured in the group assigned to this application.
    pub fn last_payload(&self) -> Option<&OdaPayload> {
        self.last_data.as_ref()
    }

    /// True when this registration assigns the group to RadioText Plus.
    pub fn is_rt_plus(&self) -> bool {
        self.app_id == ODA_RT_PLUS
    }

    /// Decode the RT+ control bits carried in the 3A message field.
    pub fn rt_plus_registration(&self) -> Option<RtPlusRegistration> {
        self.is_rt_plus().then_some(RtPlusRegistration {
            ert: self.message & 0x2000 != 0,
            cb: self.message & 0x1000 != 0,
            server_control_bits: ((self.message >> 8) & 0x0f) as u8,
            template_number: (self.message & 0xff) as u8,
        })
    }
}

/// RT+ control bits carried in the message field of a 3A registration
/// (RDS Forum R06/040).  The tags themselves always arrive in a version-A
/// group; the 3A bits announce related features.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RtPlusRegistration {
    /// Enhanced RadioText (eRT) is available alongside RT+.
    pub ert: bool,
    /// cB control bit as transmitted.
    pub cb: bool,
    /// Four server control bits used to distinguish programmes sharing a PI.
    pub server_control_bits: u8,
    /// RT+ template number.
    pub template_number: u8,
}

/// Generic view of the application data carried by an ODA-assigned group.
///
/// The payload is the five low bits of block B plus block C and block D (37
/// bits, version A), or the five low bits of block B plus block D (21 bits,
/// version B).  In a version-B group block C carries the PI (C'), not
/// application data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OdaPayload {
    pub block_b: u16,
    pub block_c: Option<u16>,
    pub block_d: Option<u16>,
    /// True when block C is the PI (C') rather than application data.
    pub version_b: bool,
}

impl OdaPayload {
    /// The five application data bits at the bottom of block B.
    pub fn block_b_low(&self) -> u8 {
        (self.block_b & 0x1f) as u8
    }

    /// Number of application data bits carried by this group.
    pub fn bit_len(&self) -> u8 {
        if self.version_b {
            21
        } else {
            37
        }
    }

    /// True when every block carrying application data was received.
    pub fn is_complete(&self) -> bool {
        self.block_d.is_some() && (self.version_b || self.block_c.is_some())
    }

    /// Application data bits packed most-significant first.  Missing blocks
    /// read as zero; block C is omitted for version-B payloads.
    pub fn bits(&self) -> u64 {
        let block_b = self.block_b_low() as u64;
        if self.version_b {
            (block_b << 16) | self.block_d.unwrap_or(0) as u64
        } else {
            (block_b << 32)
                | ((self.block_c.unwrap_or(0) as u64) << 16)
                | self.block_d.unwrap_or(0) as u64
        }
    }

    /// Decode this payload as a RadioText Plus application group.
    ///
    /// RT+ (ODA [`ODA_RT_PLUS`]) only uses version-A groups.  Its 37 bits,
    /// from the most significant, are: item toggle, item running, content
    /// type 1, start marker 1, length marker 1, content type 2, start marker
    /// 2 and a 5-bit length marker 2.  Content type 0 is the RT+ "dummy"
    /// class and is reported as no tag.
    pub fn rt_plus(&self) -> Option<RtPlus> {
        if self.version_b || !self.is_complete() {
            return None;
        }
        let bits = self.bits();
        let tag = |content_type: u64, start: u64, length: u64| {
            (content_type != 0).then(|| RtPlusTag {
                content_type: content_type as u8,
                start: start as u8,
                length: length as u8,
            })
        };
        Some(RtPlus {
            item_toggle: bits & (1 << 36) != 0,
            item_running: bits & (1 << 35) != 0,
            tags: [
                tag(
                    (bits >> 29) & 0x3f,
                    (bits >> 23) & 0x3f,
                    (bits >> 17) & 0x3f,
                ),
                tag((bits >> 11) & 0x3f, (bits >> 5) & 0x3f, bits & 0x1f),
            ],
        })
    }
}

/// RadioText Plus content type names, indexed by the 6-bit content type
/// (RDS Forum R06/040_1, 2006-07-21).  Content type 0 is the RT+ dummy class.
pub const RT_PLUS_CONTENT_TYPES: [&str; 64] = [
    "dummy_class",
    "item.title",
    "item.album",
    "item.tracknumber",
    "item.artist",
    "item.composition",
    "item.movement",
    "item.conductor",
    "item.composer",
    "item.band",
    "item.comment",
    "item.genre",
    "info.news",
    "info.news.local",
    "info.stockmarket",
    "info.sport",
    "info.lottery",
    "info.horoscope",
    "info.daily_diversion",
    "info.health",
    "info.event",
    "info.scene",
    "info.cinema",
    "info.tv",
    "info.date_time",
    "info.weather",
    "info.traffic",
    "info.alarm",
    "info.advertisement",
    "info.url",
    "info.other",
    "stationname.short",
    "stationname.long",
    "programme.now",
    "programme.next",
    "programme.part",
    "programme.host",
    "programme.editorial_staff",
    "programme.frequency",
    "programme.homepage",
    "programme.subchannel",
    "phone.hotline",
    "phone.studio",
    "phone.other",
    "sms.studio",
    "sms.other",
    "email.hotline",
    "email.studio",
    "email.other",
    "mms.other",
    "chat",
    "chat.centre",
    "vote.question",
    "vote.centre",
    "unknown",
    "unknown",
    "unknown",
    "unknown",
    "unknown",
    "place",
    "appointment",
    "identifier",
    "purchase",
    "get_data",
];

/// Name of a RadioText Plus content type, or `"unknown"` outside the
/// assigned range.
pub fn rt_plus_content_type_name(content_type: u8) -> &'static str {
    RT_PLUS_CONTENT_TYPES
        .get(content_type as usize)
        .copied()
        .unwrap_or("unknown")
}

/// One RadioText Plus tag: a content type plus the start and length markers
/// pointing into the current RadioText message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RtPlusTag {
    /// RT+ content type (1 = item title, 2 = item album, ...).
    pub content_type: u8,
    /// Zero-based character position of the first tagged character.
    pub start: u8,
    /// Additional length marker; the element spans `length + 1` characters.
    pub length: u8,
}

impl RtPlusTag {
    /// Number of RadioText characters covered by this tag.
    pub fn char_count(self) -> u8 {
        self.length.saturating_add(1)
    }

    /// Character range `start..start + char_count` within RadioText.
    pub fn range(self) -> std::ops::Range<usize> {
        let start = self.start as usize;
        start..start + self.char_count() as usize
    }

    /// Name of this tag's content type.
    pub fn content_type_name(self) -> &'static str {
        rt_plus_content_type_name(self.content_type)
    }

    /// True when the tag's range lies inside `radio_text`.  Markers count
    /// RadioText characters, not bytes, so this compares character counts.
    pub fn fits(self, radio_text: &str) -> bool {
        self.start as usize + self.char_count() as usize <= radio_text.chars().count()
    }

    /// Tagged slice of `radio_text`, or `None` when the range does not fit
    /// the current message.  A tag that arrives before the matching
    /// RadioText segment (or after the text changed) is simply unavailable
    /// rather than truncated to a wrong string.
    pub fn text<'a>(self, radio_text: &'a str) -> Option<&'a str> {
        if !self.fits(radio_text) {
            return None;
        }
        let start = self.start as usize;
        let end = start + self.char_count() as usize;
        let begin = radio_text.char_indices().nth(start).map(|(i, _)| i)?;
        let stop = radio_text
            .char_indices()
            .nth(end)
            .map(|(i, _)| i)
            .unwrap_or(radio_text.len());
        Some(&radio_text[begin..stop])
    }
}

/// A RadioText Plus tag resolved against a RadioText message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtPlusElement {
    pub content_type: u8,
    /// Name of the content type (for example `item.title`).
    pub content_type_name: &'static str,
    /// Zero-based character position of the first tagged character.
    pub start: u8,
    /// Additional length marker; the element spans `length + 1` characters.
    pub length: u8,
    /// Character range within the RadioText string.
    pub range: std::ops::Range<usize>,
    /// Tagged characters, or `None` when the tag is not valid for the
    /// current RadioText.
    pub text: Option<String>,
}

impl RtPlusElement {
    /// True when the tag range was inside the RadioText message.
    pub fn is_valid(&self) -> bool {
        self.text.is_some()
    }
}

/// RadioText Plus (RT+) tagging information from one ODA group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RtPlus {
    /// Toggles when a new programme item starts.
    pub item_toggle: bool,
    /// True while an item is running.
    pub item_running: bool,
    /// Up to two tags; a dummy (content type 0) entry is `None`.
    pub tags: [Option<RtPlusTag>; 2],
}

impl RtPlus {
    /// Resolve the tags against `radio_text`.  Tags that do not fit the
    /// current text are still returned (so callers can see the raw marker),
    /// with [`RtPlusElement::text`] set to `None`.
    pub fn tagged(&self, radio_text: &str) -> Vec<RtPlusElement> {
        self.tags
            .iter()
            .flatten()
            .map(|&tag| RtPlusElement {
                content_type: tag.content_type,
                content_type_name: tag.content_type_name(),
                start: tag.start,
                length: tag.length,
                range: tag.range(),
                text: tag.text(radio_text).map(str::to_string),
            })
            .collect()
    }
}

/// Direction a TMC event applies to relative to the location's positive
/// direction.  The transmitted bit is 0 for the positive and 1 for the
/// negative direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TmcDirection {
    #[default]
    Positive,
    Negative,
}

impl TmcDirection {
    pub fn is_negative(self) -> bool {
        matches!(self, TmcDirection::Negative)
    }
}

/// One TMC (Alert-C) user message decoded from group 8A.
///
/// Only the basic single-group fields are decoded; the event and location
/// codes are exposed as numbers because their meaning comes from the
/// broadcaster's event and location tables.  Multi-group messages are framed
/// and their optional-content fields collected, but the individual optional
/// values are not translated.  ALERT-C has no separate urgency bit: urgency
/// is carried by the event code's update class (ISO 14819-2), so it is left
/// to the consumer's event table.
///
/// Field layout (ISO 14819-1): the five low bits of block B are T (bit 4,
/// 0 = user message, 1 = tuning information), F (bit 3, 1 = single group) and
/// DP (bits 2..0, duration/persistence or continuity index).  In a
/// single-group message block C is D (bit 15, diversion advice), direction
/// (bit 14), extent (bits 13..11) and the 11-bit event code (bits 10..0);
/// block D is the 16-bit location code.  In a multi-group message the first
/// group has the same basic layout with bit 15 used as the first-group flag,
/// and later groups replace block C with framing flags, a 2-bit group
/// sequence indicator and 28 bits of free-format data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TmcMessage {
    /// The 37 application bits (block B low bits, block C, block D).
    pub raw: u64,
    /// T bit: true for a tuning-information group rather than a user message.
    pub tuning_information: bool,
    /// F bit: true for a single-group message, false for a multi-group one.
    pub single_group: bool,
    /// DP field: duration/persistence for a single-group message, or the
    /// continuity index for the groups of a multi-group message.
    pub duration_persistence: u8,
    /// D bit for a single-group message: true when a diversion is
    /// recommended.  In the first group of a multi-group message this bit is
    /// the first-group flag instead, so it is reported as false there.
    pub diversion: bool,
    pub direction: TmcDirection,
    /// Number of location-table segments the event extends over, minus one.
    pub extent: u8,
    /// 11-bit ALERT-C event code (ISO 14819-2).
    pub event: u16,
    /// 16-bit location code (ISO 14819-3).  When
    /// [`TmcMessage::location_encrypted`] is true this is the encrypted value
    /// as transmitted; the event fields are still in the clear.
    pub location: u16,
    /// True when the service announced conditional access (LTN 0 in the TMC
    /// system information) and the location code has not been decrypted.
    /// Decryption needs the provider's service key table (ISO 14819-6), which
    /// is not part of the broadcast and is not available to this decoder.
    pub location_encrypted: bool,
}

impl TmcMessage {
    pub fn is_multi_group(&self) -> bool {
        !self.single_group
    }

    /// Continuity index shared by the groups of a multi-group message.
    pub fn continuity_index(&self) -> u8 {
        self.duration_persistence
    }

    /// Human-readable duration/persistence code.  The three-bit DP field is
    /// exposed raw as [`TmcMessage::duration_persistence`]; this table is the
    /// commonly used duration interpretation and treats code 7 as the
    /// open-ended "rest of the day" value.  In a multi-group message the same
    /// bits are the continuity index, not a duration, so no duration is
    /// reported there.
    pub fn duration_name(&self) -> &'static str {
        if !self.single_group {
            return "not a duration (continuity index)";
        }
        const NAMES: [&str; 8] = [
            "no duration given",
            "15 minutes",
            "30 minutes",
            "1 hour",
            "2 hours",
            "3 hours",
            "4 hours",
            "rest of the day",
        ];
        NAMES
            .get(self.duration_persistence as usize)
            .copied()
            .unwrap_or("unknown")
    }

    /// Duration in minutes when the DP field codes a fixed duration
    /// (codes 1..=6).  Code 0 and the open-ended code 7 have no fixed value,
    /// and a multi-group message's DP field is a continuity index.
    pub fn duration_minutes(&self) -> Option<u32> {
        if !self.single_group {
            return None;
        }
        match self.duration_persistence {
            0 => None,
            dp @ 1..=6 => Some(match dp {
                1 => 15,
                2 => 30,
                3 => 60,
                4 => 120,
                5 => 180,
                _ => 240,
            }),
            _ => None,
        }
    }

    /// Built-in ISO 14819-2 event-table entry for this message's event code,
    /// when the code is part of the common subset in [`TMC_EVENTS`].
    pub fn event_info(&self) -> Option<&'static TmcEventInfo> {
        tmc_event(self.event)
    }

    /// Description of the event from the built-in ISO 14819-2 subset.
    /// Quantifier placeholders are kept as `(Q)` for the caller to fill in
    /// using [`TmcEventInfo::quantifier`].
    pub fn event_description(&self) -> Option<&'static str> {
        self.event_info().map(|info| info.description)
    }

    /// Update class (event category) of the event, when known.
    pub fn update_class(&self) -> Option<u8> {
        self.event_info().map(|info| info.update_class)
    }

    /// Name of the event's update class (for example `Accidents`), when known.
    pub fn update_class_name(&self) -> Option<&'static str> {
        self.update_class().and_then(tmc_update_class_name)
    }

    /// Urgency class of the event (normal, urgent or highly urgent).
    pub fn urgency(&self) -> Option<TmcUrgency> {
        self.event_info().map(|info| info.urgency)
    }

    /// Human-readable urgency wording, when the event is in the built-in
    /// event table.
    pub fn urgency_name(&self) -> Option<&'static str> {
        self.urgency().map(TmcUrgency::name)
    }

    /// Nature of the event (information, forecast or silent).
    pub fn nature(&self) -> Option<TmcEventNature> {
        self.event_info().map(|info| info.nature)
    }

    /// Human-readable nature wording, when the event is in the built-in event
    /// table.
    pub fn nature_name(&self) -> Option<&'static str> {
        self.nature().map(TmcEventNature::name)
    }

    /// True for the null event 2047, which carries no event description.
    pub fn is_null_event(&self) -> bool {
        self.event == TMC_EVENT_NULL
    }

    /// How the 16-bit location code should be interpreted without a location
    /// table database.
    pub fn location_kind(&self) -> TmcLocationKind {
        tmc_location_kind(self.location)
    }

    /// Country of a location that references another location table, resolved
    /// from the location table country code and the station's ECC.  The
    /// location code carries a four-bit country code but no ECC, so `ecc`
    /// disambiguates the shared country symbols.
    pub fn location_country(&self, ecc: Option<u8>) -> Option<&'static str> {
        match self.location_kind() {
            TmcLocationKind::ForeignTable { country, .. } => {
                ecc.and_then(|ecc| rds_country_code(country, ecc))
            }
            _ => None,
        }
    }
}

/// Optional-content field from a TMC multi-group message: a four-bit label
/// and the value it carries.  Labels and lengths follow the ISO 14819-1
/// optional-content table.  [`TmcField::value_text`] translates the values
/// that have a standard meaning; the raw value is always available.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TmcField {
    pub label: u8,
    /// Name of the field label (for example `Length of route affected`).
    pub name: &'static str,
    pub value: u32,
}

impl TmcField {
    /// True for the zero-length separator label.
    pub fn is_separator(&self) -> bool {
        self.label == 0x0e
    }

    /// True for a label the standard reserves.
    pub fn is_reserved(&self) -> bool {
        matches!(self.label, 0x0c | 0x0f)
    }

    /// True for the duration label.
    pub fn is_duration(&self) -> bool {
        self.label == 0
    }

    /// Duration in minutes for a duration label (codes 1..=6).  Label 0
    /// values are the same three-bit duration codes used by the single-group
    /// DP field; 0 is not allowed and 7 means "rest of the day".
    pub fn duration_minutes(&self) -> Option<u32> {
        if !self.is_duration() {
            return None;
        }
        match self.value {
            1 => Some(15),
            2 => Some(30),
            3 => Some(60),
            4 => Some(120),
            5 => Some(180),
            6 => Some(240),
            _ => None,
        }
    }

    /// Duration wording for a duration label.
    pub fn duration_name(&self) -> Option<&'static str> {
        if !self.is_duration() {
            return None;
        }
        const NAMES: [&str; 8] = [
            "no duration given",
            "15 minutes",
            "30 minutes",
            "1 hour",
            "2 hours",
            "3 hours",
            "4 hours",
            "rest of the day",
        ];
        NAMES.get(self.value as usize).copied()
    }

    /// Length of the route affected in kilometres (label 2).  The five-bit
    /// value is the TMC distance code: 1..=10 is direct, 11..=15 steps by two
    /// and 16..=31 steps by five.
    pub fn route_length_km(&self) -> Option<u16> {
        if self.label != 2 {
            return None;
        }
        match self.value {
            0 => None,
            value @ 1..=10 => Some(value as u16),
            value @ 11..=15 => Some(10 + (value as u16 - 10) * 2),
            value @ 16..=31 => Some(20 + (value as u16 - 15) * 5),
            _ => None,
        }
    }

    /// Speed-limit advice in km/h (label 3).  Each step is 5 km/h and 0
    /// means that no speed-limit advice was sent.
    pub fn speed_limit_kmh(&self) -> Option<u16> {
        if self.label != 3 || self.value == 0 {
            return None;
        }
        Some(self.value as u16 * 5)
    }

    /// Human-readable value for the labels that have a standard meaning.
    /// Labels whose value depends on the event (the two quantifiers) or that
    /// carry opaque data return `None`; the raw value is still available.
    pub fn value_text(&self) -> Option<String> {
        match self.label {
            0 => self.duration_name().map(str::to_string),
            1 => tmc_control_code_name(self.value as u8).map(str::to_string),
            2 => self.route_length_km().map(|km| format!("{km} km")),
            3 => self.speed_limit_kmh().map(|kmh| format!("{kmh} km/h")),
            6 => tmc_supplementary_info(self.value as u8).map(str::to_string),
            9 => tmc_event(self.value as u16).map(|event| event.description.to_string()),
            0x0a..=0x0d => Some(tmc_location_kind(self.value as u16).name().to_string()),
            _ => None,
        }
    }
}

/// Length in bits of each TMC optional-content label (ISO 14819-1).
const TMC_FIELD_LENGTHS: [u8; 16] = [3, 3, 5, 5, 5, 8, 8, 8, 8, 11, 16, 16, 16, 16, 0, 0];
/// Names of the TMC optional-content labels, indexed by label.
const TMC_FIELD_NAMES: [&str; 16] = [
    "Duration",
    "Control code",
    "Length of route affected",
    "Speed limit advice",
    "Quantifier",
    "Quantifier",
    "Supplementary information code",
    "Explicit start time",
    "Explicit stop time",
    "Additional event",
    "Diversion instruction",
    "Destination",
    "Precise location",
    "Cross linkage",
    "Separator",
    "Reserved for future use",
];

/// Control-code values carried by optional-content label 1 (ISO 14819-1).
const TMC_CONTROL_CODE_NAMES: [&str; 8] = [
    "urgency increased",
    "urgency decreased",
    "directionality inverted",
    "duration/persistence inverted",
    "spoken words inverted",
    "diversion advice",
    "extent + 8",
    "extent + 16",
];

/// Name of a TMC optional-content control code (label 1 value).
pub fn tmc_control_code_name(code: u8) -> Option<&'static str> {
    TMC_CONTROL_CODE_NAMES.get(code as usize).copied()
}

/// Common supplementary-information phrases carried by optional-content
/// label 6 (ISO 14819-2).  The subset covers the general driving advice and
/// vehicle-category codes that appear most often in broadcasts.
#[rustfmt::skip]
static TMC_SUPPLEMENTARY: &[(u8, &str)] = &[
    (1, "heavy lorries are recommended to avoid the area"),
    (2, "follow signs"),
    (3, "follow diversion signs"),
    (4, "diversion in operation"),
    (5, "no suitable diversion available"),
    (6, "diversion is no longer recommended"),
    (7, "for exceptional loads only"),
    (8, "for heavy vehicles only"),
    (9, "for cars and light vehicles only"),
    (10, "snowploughs in use"),
    (11, "gritting vehicles in use"),
    (12, "drive carefully"),
    (13, "keep your distance"),
    (14, "observe signals"),
    (15, "overtake with care"),
    (16, "cross junction with care"),
    (17, "no overtaking"),
    (18, "use headlights"),
    (19, "use fog lights"),
    (20, "do not leave your vehicle"),
    (21, "switch off engine"),
    (22, "close all windows. Turn off heater and vents"),
    (23, "test your brakes"),
    (24, "winter equipment recommended"),
    (25, "snow chains recommended"),
    (26, "snow chains mandatory"),
    (27, "keep to the left"),
    (28, "keep to the right"),
    (29, "use hard shoulder as lane"),
    (30, "do not drive on the hard shoulder"),
    (31, "in the opposite direction"),
    (32, "in the opposing lanes"),
    (33, "in the overtaking lane"),
    (34, "in the crawler lane"),
    (35, "in the right lane"),
    (36, "in the middle lane"),
    (37, "in the left lane"),
    (38, "on the roadway"),
    (39, "police directing traffic"),
    (40, "police in attendance"),
    (41, "extra police patrols in operation"),
    (42, "rescue and recovery work in progress"),
    (43, "look out for flagman"),
    (44, "why not park-and-ride?"),
    (45, "why not try public transport?"),
    (46, "only travel if absolutely necessary"),
    (47, "increased risk of accident"),
    (48, "on bridges"),
    (49, "in shaded areas"),
    (50, "entering or leaving tunnels"),
    (51, "winter closure"),
    (52, "batch service in progress"),
    (53, "the north"),
    (54, "the north-east"),
    (55, "the east"),
    (56, "the south-east"),
    (57, "the south"),
    (58, "the south-west"),
    (59, "the west"),
    (60, "the north-west"),
    (61, "follow special diversion markers"),
    (62, "do not follow diversion signs"),
    (63, "follow local diversion"),
    (64, "compulsory diversion in operation"),
    (65, "for petrol-engined vehicles only"),
    (66, "for diesel-engined vehicles only"),
    (67, "for LPG vehicles only"),
    (68, "local drivers are recommended to avoid the area"),
    (69, "for 4-wheel-drive with snow tyres or chains only"),
    (70, "in the median"),
    (71, "for cars only"),
    (72, "for light vehicles only"),
    (73, "for vehicles with catalytic converters"),
    (74, "for vehicles without catalytic converters"),
    (75, "for cars with trailers only"),
    (76, "for cars with caravans only"),
    (77, "for vehicles with trailers only"),
    (78, "for heavy lorries only"),
    (79, "for buses only"),
    (80, "for articulated vehicles only"),
    (81, "for high-sided vehicles only"),
    (82, "for hazardous loads only"),
    (83, "for abnormal loads only"),
    (84, "with even-numbered registration plates"),
    (85, "with odd-numbered registration plates"),
    (86, "for all vehicles"),
    (88, "for through traffic"),
    (89, "for rail services"),
    (90, "on the underground"),
    (91, "danger"),
    (92, "repairs in progress"),
    (93, "pilot car in operation"),
    (94, "emergency vehicles at scene"),
    (95, "traffic being directed around accident area"),
    (96, "danger of explosion"),
    (97, "danger of fire"),
    (98, "radiation hazard"),
    (99, "toxic leak"),
    (100, "firemen directing traffic"),
];

/// Description of a TMC supplementary-information code.
pub fn tmc_supplementary_info(code: u8) -> Option<&'static str> {
    TMC_SUPPLEMENTARY
        .binary_search_by_key(&code, |&(code, _)| code)
        .ok()
        .map(|index| TMC_SUPPLEMENTARY[index].1)
}

/// Nature of a TMC event (ISO 14819-2 event list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmcEventNature {
    /// Current information.
    Information,
    /// Forecast information.
    Forecast,
    /// A silent message (usually a cancellation).
    Silent,
}

impl TmcEventNature {
    pub fn name(self) -> &'static str {
        match self {
            TmcEventNature::Information => "information",
            TmcEventNature::Forecast => "forecast",
            TmcEventNature::Silent => "silent",
        }
    }
}

/// Urgency assigned to a TMC event by the event table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmcUrgency {
    Normal,
    Urgent,
    HighlyUrgent,
}

impl TmcUrgency {
    pub fn name(self) -> &'static str {
        match self {
            TmcUrgency::Normal => "normal",
            TmcUrgency::Urgent => "urgent",
            TmcUrgency::HighlyUrgent => "highly urgent",
        }
    }
}

/// Quantifier type used by an event's `(Q)` placeholder (ISO 14819-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmcQuantifier {
    SmallNumber,
    Number,
    LessThanMetres,
    Percent,
    UpToKmh,
    UpToMinutes,
    DegreesCelsius,
    Time,
    Tonnes,
    Metres,
    UpToMillimetres,
    Mhz,
    Khz,
}

impl TmcQuantifier {
    pub fn name(self) -> &'static str {
        match self {
            TmcQuantifier::SmallNumber => "small number",
            TmcQuantifier::Number => "number",
            TmcQuantifier::LessThanMetres => "less than (metres)",
            TmcQuantifier::Percent => "percent",
            TmcQuantifier::UpToKmh => "speed (km/h)",
            TmcQuantifier::UpToMinutes => "time (minutes/hours)",
            TmcQuantifier::DegreesCelsius => "temperature (degrees Celsius)",
            TmcQuantifier::Time => "time",
            TmcQuantifier::Tonnes => "weight (tonnes)",
            TmcQuantifier::Metres => "length (metres)",
            TmcQuantifier::UpToMillimetres => "precipitation (millimetres)",
            TmcQuantifier::Mhz => "frequency (MHz)",
            TmcQuantifier::Khz => "frequency (kHz)",
        }
    }
}

/// One entry from the built-in ISO 14819-2 event-list subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TmcEventInfo {
    pub code: u16,
    /// Event text.  `(Q)` marks the event's quantifier placeholder.
    pub description: &'static str,
    pub nature: TmcEventNature,
    pub urgency: TmcUrgency,
    pub quantifier: TmcQuantifier,
    /// True when the event usually lasts longer than a day.
    pub long_lasting: bool,
    /// True when the event duration is expressed silently.
    pub silent_duration: bool,
    /// True when the event applies in both directions.
    pub bidirectional: bool,
    /// ISO 14819-2 update class (event category), 1..=39.
    pub update_class: u8,
}

impl TmcEventInfo {
    /// Name of this event's update class, when the class has a standard name.
    pub fn update_class_name(&self) -> Option<&'static str> {
        tmc_update_class_name(self.update_class)
    }
}

/// Update-class (event category) names from ISO 14819-2.  Classes above 31
/// are later additions to the standard and are reported by number.
const TMC_UPDATE_CLASS_NAMES: [&str; 32] = [
    "unknown",
    "Level of service",
    "Expected level of service",
    "Accidents",
    "Incidents",
    "Closures and lane restrictions",
    "Carriageway restrictions",
    "Exit restrictions",
    "Entry restrictions",
    "Traffic restrictions",
    "Carpool information",
    "Roadworks",
    "Obstruction hazards",
    "Dangerous situations",
    "Road conditions",
    "Temperatures",
    "Precipitation and visibility",
    "Wind and air quality",
    "Activities",
    "Security alerts",
    "Delays",
    "Cancellations",
    "Travel time information",
    "Dangerous vehicles",
    "Exceptional loads / vehicles",
    "Traffic equipment status",
    "Size and weight limits",
    "Parking restrictions",
    "Parking",
    "Reference to audio broadcasts",
    "Service messages",
    "Special messages",
];

/// Name of a TMC update class (event category), or `None` for classes the
/// standard added after the original 31 categories.
pub fn tmc_update_class_name(update_class: u8) -> Option<&'static str> {
    TMC_UPDATE_CLASS_NAMES
        .get(update_class as usize)
        .copied()
        .filter(|name| *name != "unknown")
}

#[rustfmt::skip]
/// Built-in common subset of the ISO 14819-2 event list, sorted by code.
///
/// The full table has about 1,500 entries; this subset covers the situations
/// most often broadcast (traffic flow, accidents, closures, roadworks,
/// obstructions, weather, restrictions, delays, security, vehicle hazards,
/// equipment faults and service messages).  Unknown codes return `None`
/// rather than a guessed description.
pub static TMC_EVENTS: &[TmcEventInfo] = &[
    TmcEventInfo { code: 1, description: "traffic problem", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 2, description: "queuing traffic (with average speeds Q). Danger of stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 12, description: "(Q) accident(s), traffic being directed around accident area", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 16, description: "closed, rescue and recovery work in progress", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 24, description: "bridge closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 9 },
    TmcEventInfo { code: 25, description: "tunnel closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 9 },
    TmcEventInfo { code: 26, description: "bridge blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 6 },
    TmcEventInfo { code: 27, description: "tunnel blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 6 },
    TmcEventInfo { code: 28, description: "road closed intermittently", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 9 },
    TmcEventInfo { code: 39, description: "reopening of bridge expected (Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 39 },
    TmcEventInfo { code: 41, description: "(Q) overtaking lane(s) closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 42, description: "(Q) overtaking lane(s) blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 51, description: "roadworks, (Q) overtaking lane(s) closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 52, description: "(Q sets of) roadworks on the hard shoulder", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 11 },
    TmcEventInfo { code: 53, description: "(Q sets of) roadworks in the emergency lane", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 11 },
    TmcEventInfo { code: 55, description: "traffic problem expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 2 },
    TmcEventInfo { code: 56, description: "traffic congestion expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 2 },
    TmcEventInfo { code: 61, description: "(Q) object(s) on roadway", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 12 },
    TmcEventInfo { code: 63, description: "(Q) object(s) on the road. Danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 12 },
    TmcEventInfo { code: 64, description: "burst pipe. Danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 12 },
    TmcEventInfo { code: 70, description: "traffic congestion, average speed of 10 km/h", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 71, description: "traffic congestion, average speed of 20 km/h", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 72, description: "traffic congestion, average speed of 30 km/h", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 73, description: "traffic congestion, average speed of 40 km/h", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 74, description: "traffic congestion, average speed of 50 km/h", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 75, description: "traffic congestion, average speed of 60 km/h", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 76, description: "traffic congestion, average speed of 70 km/h", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 80, description: "heavy traffic has to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 32 },
    TmcEventInfo { code: 81, description: "traffic congestion has to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 32 },
    TmcEventInfo { code: 88, description: "traffic congestion forecast withdrawn", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: true, bidirectional: false, update_class: 32 },
    TmcEventInfo { code: 101, description: "stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 107, description: "stationary traffic expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 2 },
    TmcEventInfo { code: 108, description: "queuing traffic (with average speeds Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 114, description: "queuing traffic expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 2 },
    TmcEventInfo { code: 115, description: "slow traffic (with average speeds Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 121, description: "slow traffic expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 2 },
    TmcEventInfo { code: 122, description: "heavy traffic (with average speeds Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 123, description: "heavy traffic expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 2 },
    TmcEventInfo { code: 127, description: "traffic congestion cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 130, description: "danger of stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 132, description: "danger of queuing traffic (with average speeds Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 133, description: "long queues (with average speeds Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 136, description: "traffic congestion (with average speeds Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 138, description: "queuing traffic (with average speeds Q). Approach with care", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToKmh, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 141, description: "all accidents cleared, no problems to report", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 201, description: "(Q) accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 202, description: "(Q) serious accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 203, description: "multi-vehicle accident (involving Q vehicles)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 204, description: "accident involving (a/Q) heavy lorr(y/ies)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 205, description: "(Q) accident(s) involving hazardous materials", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 206, description: "(Q) fuel spillage accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 207, description: "(Q) chemical spillage accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 211, description: "(Q) broken down vehicle(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 4 },
    TmcEventInfo { code: 212, description: "(Q) broken down heavy lorr(y/ies)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 4 },
    TmcEventInfo { code: 213, description: "(Q) vehicle fire(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 215, description: "(Q) accident(s). Stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 221, description: "(Q) accident(s). Danger of stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 222, description: "(Q) accident(s). Queuing traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 240, description: "road closed due to (Q) accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 241, description: "(Q) accident(s). Right lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 242, description: "(Q) accident(s). Centre lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 243, description: "(Q) accident(s). Left lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 244, description: "(Q) accident(s). Hard shoulder blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 245, description: "(Q) accident(s). Two lanes blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 246, description: "(Q) accident(s). Three lanes blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 247, description: "accident. Delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 249, description: "accident. Long delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 278, description: "(Q) shed load(s). Stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 303, description: "blocked by (Q) shed load(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 304, description: "(Q) shed load(s). Right lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 305, description: "(Q) shed load(s). Centre lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 306, description: "(Q) shed load(s). Left lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 307, description: "(Q) shed load(s). Hard shoulder blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 308, description: "(Q) shed load(s). Two lanes blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 309, description: "(Q) shed load(s). Three lanes blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 310, description: "shed load. Delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 312, description: "shed load. Long delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 313, description: "(Q) broken down vehicle(s). Stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 323, description: "blocked by (Q) broken down vehicle(s).", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 324, description: "(Q) broken down vehicle(s). Right lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 325, description: "(Q) broken down vehicle(s). Centre lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 326, description: "(Q) broken down vehicle(s). Left lane blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 327, description: "(Q) broken down vehicle(s). Hard shoulder blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 328, description: "(Q) broken down vehicle(s). Two lanes blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 329, description: "(Q) broken down vehicle(s). Three lanes blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 330, description: "broken down vehicle. Delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 332, description: "broken down vehicle. Long delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 333, description: "accident cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 335, description: "accident involving (a/Q) bus(es)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 336, description: "(Q) oil spillage accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 337, description: "(Q) overturned vehicle(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 338, description: "(Q) overturned heavy lorr(y/ies)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 343, description: "(Q) earlier accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 344, description: "accident investigation work", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 345, description: "(Q) secondary accident(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 346, description: "(Q) broken down bus(es)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 4 },
    TmcEventInfo { code: 347, description: "(Q) overheight vehicle(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 351, description: "(Q) accident(s) in roadworks area", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 359, description: "(Q) shed load(s). Danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 12 },
    TmcEventInfo { code: 391, description: "accident investigation work. Danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 3 },
    TmcEventInfo { code: 393, description: "(Q) broken down vehicle(s). Danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 4 },
    TmcEventInfo { code: 394, description: "(Q) broken down heavy lorr(y/ies). Danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 4 },
    TmcEventInfo { code: 395, description: "road cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 4 },
    TmcEventInfo { code: 396, description: "incident cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 4 },
    TmcEventInfo { code: 399, description: "message cancelled", nature: TmcEventNature::Silent, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 8 },
    TmcEventInfo { code: 401, description: "closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 402, description: "blocked", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 5 },
    TmcEventInfo { code: 403, description: "closed for heavy vehicles (over Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::Tonnes, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 9 },
    TmcEventInfo { code: 406, description: "(Q th) entry slip road closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 8 },
    TmcEventInfo { code: 407, description: "(Q th) exit slip road closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 7 },
    TmcEventInfo { code: 408, description: "slip roads closed", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 7 },
    TmcEventInfo { code: 409, description: "slip road restrictions", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 7 },
    TmcEventInfo { code: 410, description: "closed ahead. Stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 417, description: "closed ahead. Queuing traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 435, description: "closed ahead. Delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 437, description: "closed ahead. Long delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 916, description: "road surface in poor condition", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 14 },
    TmcEventInfo { code: 1001, description: "hazardous driving conditions (above Q hundred metres)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 14 },
    TmcEventInfo { code: 1002, description: "danger of aquaplaning", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 14 },
    TmcEventInfo { code: 1046, description: "ice expected (above Q hundred metres)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 34 },
    TmcEventInfo { code: 1049, description: "icy patches expected (above Q hundred metres)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 34 },
    TmcEventInfo { code: 1051, description: "black ice expected (above Q hundred metres)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 34 },
    TmcEventInfo { code: 1101, description: "heavy snowfall (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMillimetres, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 16 },
    TmcEventInfo { code: 1102, description: "heavy snowfall (Q). Visibility reduced to <30 m", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMillimetres, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 16 },
    TmcEventInfo { code: 1103, description: "heavy snowfall (Q). Visibility reduced to <50 m", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMillimetres, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 16 },
    TmcEventInfo { code: 1117, description: "(Q probability of) overcast weather", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Percent, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 33 },
    TmcEventInfo { code: 1118, description: "(Q probability of) mostly cloudy", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Percent, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 33 },
    TmcEventInfo { code: 1119, description: "(Q probability of) partly cloudy", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Percent, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 33 },
    TmcEventInfo { code: 1190, description: "severe smog", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 17 },
    TmcEventInfo { code: 1191, description: "severe exhaust pollution", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 17 },
    TmcEventInfo { code: 1201, description: "tornadoes", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 17 },
    TmcEventInfo { code: 1206, description: "moderate winds (Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToKmh, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 36 },
    TmcEventInfo { code: 1207, description: "light winds (Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToKmh, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 36 },
    TmcEventInfo { code: 1208, description: "calm weather", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 36 },
    TmcEventInfo { code: 1311, description: "(Q probability of) severe exhaust pollution", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Percent, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 35 },
    TmcEventInfo { code: 1328, description: "(Q probability of) air quality: good", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Percent, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 35 },
    TmcEventInfo { code: 1329, description: "(Q probability of) air quality: fair", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Percent, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 35 },
    TmcEventInfo { code: 1351, description: "maximum temperature (of Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::DegreesCelsius, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 37 },
    TmcEventInfo { code: 1352, description: "hot, (maximum temperature Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::DegreesCelsius, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 37 },
    TmcEventInfo { code: 1353, description: "warm, (maximum temperature Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::DegreesCelsius, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 37 },
    TmcEventInfo { code: 1354, description: "mild, (maximum temperature Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::DegreesCelsius, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 37 },
    TmcEventInfo { code: 1355, description: "cool, (maximum temperature Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::DegreesCelsius, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 37 },
    TmcEventInfo { code: 1476, description: "security incident", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 19 },
    TmcEventInfo { code: 1477, description: "police checkpoint", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 19 },
    TmcEventInfo { code: 1478, description: "terrorist incident", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 19 },
    TmcEventInfo { code: 1492, description: "security alert withdrawn", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 19 },
    TmcEventInfo { code: 1496, description: "traffic disruption cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 18 },
    TmcEventInfo { code: 1498, description: "police activity ongoing", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 13 },
    TmcEventInfo { code: 1499, description: "medical emergency ongoing", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 13 },
    TmcEventInfo { code: 1515, description: "security alert", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 19 },
    TmcEventInfo { code: 1571, description: "security alert. Stationary traffic", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 1 },
    TmcEventInfo { code: 1580, description: "closed due to security alert", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 9 },
    TmcEventInfo { code: 1581, description: "security alert. Delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1583, description: "security alert. Long delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1588, description: "civil emergency cancelled", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 19 },
    TmcEventInfo { code: 1601, description: "delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1602, description: "delays up to 15 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1603, description: "delays up to 30 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1604, description: "delays up to one hour", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1605, description: "delays up to two hours", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1606, description: "delays of several hours", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1607, description: "delays (Q) expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1608, description: "long delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1615, description: "service suspended (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::Time, long_lasting: true, silent_duration: true, bidirectional: false, update_class: 21 },
    TmcEventInfo { code: 1621, description: "delays up to 5 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1622, description: "delays up to 10 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1623, description: "delays up to 20 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1624, description: "delays up to 25 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1625, description: "delays up to 40 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1626, description: "delays up to 50 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1627, description: "delays up to 90 minutes", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1628, description: "delays up to three hours", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1629, description: "delays up to four hours", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1630, description: "delays up to five hours", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1631, description: "very long delays (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1632, description: "delays of uncertain duration", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1633, description: "delayed until further notice", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 21 },
    TmcEventInfo { code: 1635, description: "park and ride service not operating (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 21 },
    TmcEventInfo { code: 1636, description: "special public transport services operating (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 21 },
    TmcEventInfo { code: 1637, description: "normal services not operating (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 21 },
    TmcEventInfo { code: 1638, description: "rail services not operating (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 21 },
    TmcEventInfo { code: 1639, description: "bus services not operating (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 21 },
    TmcEventInfo { code: 1640, description: "shuttle service operating (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 21 },
    TmcEventInfo { code: 1648, description: "delays cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1653, description: "long delays expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1654, description: "very long delays expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 20 },
    TmcEventInfo { code: 1680, description: "delays (Q) have to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 38 },
    TmcEventInfo { code: 1681, description: "delays of several hours have to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 38 },
    TmcEventInfo { code: 1682, description: "closed ahead. Delays (Q) have to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 38 },
    TmcEventInfo { code: 1683, description: "roadworks. Delays (Q) have to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::UpToMinutes, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 38 },
    TmcEventInfo { code: 1684, description: "flooding. Delays (Q) have to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::UpToMinutes, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 38 },
    TmcEventInfo { code: 1688, description: "long delays have to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 38 },
    TmcEventInfo { code: 1689, description: "very long delays have to be expected", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 38 },
    TmcEventInfo { code: 1690, description: "delay forecast withdrawn", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 38 },
    TmcEventInfo { code: 1700, description: "(Q) slow moving maintenance vehicle(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 12 },
    TmcEventInfo { code: 1706, description: "(Q) emergency vehicles", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 23 },
    TmcEventInfo { code: 1707, description: "(Q) high-speed emergency vehicles", nature: TmcEventNature::Information, urgency: TmcUrgency::HighlyUrgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 23 },
    TmcEventInfo { code: 1709, description: "spillage occurring from moving vehicle", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 12 },
    TmcEventInfo { code: 1710, description: "objects falling from moving vehicle", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 23 },
    TmcEventInfo { code: 1712, description: "road cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 12 },
    TmcEventInfo { code: 1731, description: "(Q) abnormal load(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1732, description: "(Q) wide load(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1733, description: "(Q) long load(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1734, description: "(Q) slow vehicle(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1735, description: "(Q) track-laying vehicle(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1736, description: "(Q) vehicle(s) carrying hazardous materials. Danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 23 },
    TmcEventInfo { code: 1737, description: "(Q) convoy(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1738, description: "(Q) military convoy(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1739, description: "(Q) overheight load(s), danger", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1754, description: "(Q) slow vehicle(s)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 24 },
    TmcEventInfo { code: 1765, description: "(Q) vehicle(s) carrying hazardous materials", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 23 },
    TmcEventInfo { code: 1768, description: "Vehicles carrying hazardous materials have to stop at next safe place!", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 23 },
    TmcEventInfo { code: 1771, description: "warning cleared", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: false, update_class: 13 },
    TmcEventInfo { code: 1801, description: "lane control signs not working", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 25 },
    TmcEventInfo { code: 1802, description: "emergency telephones not working", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 25 },
    TmcEventInfo { code: 1803, description: "emergency telephone number not working", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 25 },
    TmcEventInfo { code: 1838, description: "lane control signs working incorrectly", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 25 },
    TmcEventInfo { code: 1839, description: "lane control signs operating", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 25 },
    TmcEventInfo { code: 1849, description: "tunnel ventilation not working", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 25 },
    TmcEventInfo { code: 1851, description: "temporary width limit (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Metres, long_lasting: true, silent_duration: true, bidirectional: false, update_class: 26 },
    TmcEventInfo { code: 1855, description: "less than 50 parking spaces available", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1856, description: "no parking information available (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1861, description: "temporary height limit (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Metres, long_lasting: true, silent_duration: true, bidirectional: false, update_class: 26 },
    TmcEventInfo { code: 1872, description: "temporary gross weight limit (Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Tonnes, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 26 },
    TmcEventInfo { code: 1886, description: "normal parking restrictions lifted", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 27 },
    TmcEventInfo { code: 1887, description: "special parking restrictions in force", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: true, update_class: 27 },
    TmcEventInfo { code: 1897, description: "less than 10 parking spaces available", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1898, description: "less than 20 parking spaces available", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1899, description: "less than 30 parking spaces available", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1900, description: "less than 40 parking spaces available", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1905, description: "less than (Q) car parking spaces available", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Number, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1907, description: "(null event)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 31 },
    TmcEventInfo { code: 1917, description: "automatic toll system not working, pay manually", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 25 },
    TmcEventInfo { code: 1926, description: "no parking spaces available", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1927, description: "no parking (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 27 },
    TmcEventInfo { code: 1930, description: "this TMC-service is not active (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1932, description: "detailed information is provided by another TMC service", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1938, description: "park and ride information service resumed", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 1939, description: "travel information telephone service availiable", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1940, description: "additional regional information is provided by another TMC service", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1944, description: "this service provides major road information", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1945, description: "this service provides regional travel information", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1946, description: "this service provides local travel information", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: true, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1953, description: "this TMC-service is being suspended (at Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1954, description: "active TMC-service will resume (at Q)", nature: TmcEventNature::Forecast, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 30 },
    TmcEventInfo { code: 1990, description: "car park closed (until Q)", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::Time, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 28 },
    TmcEventInfo { code: 2006, description: "closed for vehicles with less than three occupants", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 10 },
    TmcEventInfo { code: 2007, description: "closed for vehicles with only one occupant", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: true, silent_duration: false, bidirectional: false, update_class: 10 },
    TmcEventInfo { code: 2013, description: "service area busy", nature: TmcEventNature::Information, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: false, update_class: 9 },
    TmcEventInfo { code: 2044, description: "danger of snow patches", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 14 },
    TmcEventInfo { code: 2045, description: "snow patches", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 14 },
    TmcEventInfo { code: 2046, description: "Convoy service required due to bad weather", nature: TmcEventNature::Information, urgency: TmcUrgency::Urgent, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: false, bidirectional: true, update_class: 9 },
    TmcEventInfo { code: 2047, description: "(null message)", nature: TmcEventNature::Silent, urgency: TmcUrgency::Normal, quantifier: TmcQuantifier::SmallNumber, long_lasting: false, silent_duration: true, bidirectional: true, update_class: 31 },
];

/// Look up an event code in the built-in ISO 14819-2 subset.
pub fn tmc_event(code: u16) -> Option<&'static TmcEventInfo> {
    TMC_EVENTS
        .binary_search_by_key(&code, |event| event.code)
        .ok()
        .map(|index| &TMC_EVENTS[index])
}

/// How a TMC location code is interpreted without a location-table database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmcLocationKind {
    /// An ordinary point or segment in the service's location table.
    Point,
    /// A reference to another location table (the Inter-Road feature).  The
    /// referenced country is the four-bit location table country code.
    ForeignTable { country: u8, location_table: u8 },
    /// The message applies to every location.
    Everybody,
    /// Silent message; no location is displayed.
    Silent,
    /// The message carries no location.
    NoLocation,
    /// A reserved or unassigned code.
    Reserved,
}

impl TmcLocationKind {
    pub fn name(self) -> &'static str {
        match self {
            TmcLocationKind::Point => "point",
            TmcLocationKind::ForeignTable { .. } => "foreign location table",
            TmcLocationKind::Everybody => "everybody",
            TmcLocationKind::Silent => "silent",
            TmcLocationKind::NoLocation => "no location",
            TmcLocationKind::Reserved => "reserved",
        }
    }

    /// The referenced country and location table for [`Self::ForeignTable`].
    pub fn foreign_table(self) -> Option<(u8, u8)> {
        match self {
            TmcLocationKind::ForeignTable {
                country,
                location_table,
            } => Some((country, location_table)),
            _ => None,
        }
    }

    pub fn is_point(self) -> bool {
        matches!(self, TmcLocationKind::Point)
    }
}

/// Classify a 16-bit ALERT-C location code.
///
/// Codes 1..=63487 are ordinary points in the service's location table.
/// Codes with the top six bits set reference another location table: bits
/// 9..6 are the four-bit location table country code and bits 5..0 the six-bit
/// location table number.  The all-ones codes are the standard special
/// values (everybody, silent, no location).
pub fn tmc_location_kind(code: u16) -> TmcLocationKind {
    match code {
        TMC_LOCATION_EVERYBODY => TmcLocationKind::Everybody,
        TMC_LOCATION_SILENT => TmcLocationKind::Silent,
        TMC_LOCATION_NONE | 0 => TmcLocationKind::NoLocation,
        _ if code & TMC_LOCATION_FOREIGN_MASK == TMC_LOCATION_FOREIGN_MASK => {
            let country = ((code >> 6) & 0x0f) as u8;
            let location_table = (code & 0x3f) as u8;
            if country == 0 || location_table == 0 {
                TmcLocationKind::Reserved
            } else {
                TmcLocationKind::ForeignTable {
                    country,
                    location_table,
                }
            }
        }
        _ if code <= TMC_LOCATION_MAX_POINT => TmcLocationKind::Point,
        _ => TmcLocationKind::Reserved,
    }
}

/// RDS country/area code from a PI country symbol and the Extended Country
/// Code (EN 50067 Annex D, Table D.1 / RDS Forum R08/008_7 Table D.2).
///
/// The four-bit PI symbol is shared between countries in different ITU
/// regions; the ECC selects the region and country.  Returns the two-letter
/// ISO code, or `None` when the combination is unassigned.
#[rustfmt::skip]
pub fn rds_country_code(country: u8, ecc: u8) -> Option<&'static str> {
    let row: [&'static str; 15] = match ecc {
        0xA0 => ["us", "us", "us", "us", "us", "us", "us", "us", "us", "us", "us", "--", "us", "us", "--"],
        0xA1 => ["--", "--", "--", "--", "--", "--", "--", "--", "--", "--", "ca", "ca", "ca", "ca", "gl"],
        0xA2 => ["ai", "ag", "ec", "fk", "bb", "bz", "ky", "cr", "cu", "ar", "br", "bm", "an", "gp", "bs"],
        0xA3 => ["bo", "co", "jm", "mq", "gf", "py", "ni", "--", "pa", "dm", "do", "cl", "gd", "tc", "gy"],
        0xA4 => ["gt", "hn", "aw", "--", "ms", "tt", "pe", "sr", "uy", "kn", "lc", "sv", "ht", "ve", "--"],
        0xA5 => ["--", "--", "--", "--", "--", "--", "--", "--", "--", "--", "mx", "vc", "mx", "mx", "mx"],
        0xA6 => ["--", "--", "--", "--", "--", "--", "--", "--", "--", "--", "--", "--", "--", "--", "pm"],
        0xD0 => ["cm", "cf", "dj", "mg", "ml", "ao", "gq", "ga", "gn", "za", "bf", "cg", "tg", "bj", "mw"],
        0xD1 => ["na", "lr", "gh", "mr", "st", "cv", "sn", "gm", "bi", "--", "bw", "km", "tz", "et", "bg"],
        0xD2 => ["sl", "zw", "mz", "ug", "sz", "ke", "so", "ne", "td", "gw", "zr", "ci", "tz", "zm", "--"],
        0xD3 => ["--", "--", "eh", "--", "rw", "ls", "--", "sc", "--", "mu", "--", "sd", "--", "--", "--"],
        0xE0 => ["de", "dz", "ad", "il", "it", "be", "ru", "ps", "al", "at", "hu", "mt", "de", "--", "eg"],
        0xE1 => ["gr", "cy", "sm", "ch", "jo", "fi", "lu", "bg", "dk", "gi", "iq", "gb", "ly", "ro", "fr"],
        0xE2 => ["ma", "cz", "pl", "va", "sk", "sy", "tn", "--", "li", "is", "mc", "lt", "rs", "es", "no"],
        0xE3 => ["me", "ie", "tr", "mk", "--", "--", "--", "nl", "lv", "lb", "az", "hr", "kz", "se", "by"],
        0xE4 => ["md", "ee", "kg", "--", "--", "ua", "ks", "pt", "si", "am", "--", "ge", "--", "--", "ba"],
        0xF0 => ["au", "au", "au", "au", "au", "au", "au", "au", "sa", "af", "mm", "cn", "kp", "bh", "my"],
        0xF1 => ["ki", "bt", "bd", "pk", "fj", "om", "nr", "ir", "nz", "sb", "bn", "lk", "tw", "kr", "hk"],
        0xF2 => ["kw", "qa", "kh", "ws", "in", "mo", "vn", "ph", "jp", "sg", "mv", "id", "ae", "np", "vu"],
        0xF3 => ["la", "th", "to", "--", "--", "--", "--", "--", "pg", "--", "ye", "--", "--", "fm", "mn"],
        _ => return None,
    };
    let code = *row.get(country.checked_sub(1)? as usize)?;
    (code != "--").then_some(code)
}

/// Message geographical scope from the four MGS bits in TMC system
/// information (ISO 14819-1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TmcScope {
    pub international: bool,
    pub national: bool,
    pub regional: bool,
    pub urban: bool,
}

impl TmcScope {
    pub fn from_bits(bits: u8) -> Self {
        Self {
            international: bits & 0x8 != 0,
            national: bits & 0x4 != 0,
            regional: bits & 0x2 != 0,
            urban: bits & 0x1 != 0,
        }
    }

    pub fn bits(self) -> u8 {
        (self.international as u8) << 3
            | (self.national as u8) << 2
            | (self.regional as u8) << 1
            | self.urban as u8
    }

    pub fn is_empty(self) -> bool {
        self.bits() == 0
    }

    /// Scope names in the order international, national, regional, urban.
    pub fn names(self) -> Vec<&'static str> {
        [
            (self.international, "international"),
            (self.national, "national"),
            (self.regional, "regional"),
            (self.urban, "urban"),
        ]
        .into_iter()
        .filter_map(|(set, name)| set.then_some(name))
        .collect()
    }
}

/// Test state announced by a TMC encryption administration group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmcTestMode {
    /// No test in progress.
    Clear,
    /// Static test mode.
    Static,
    /// Dynamic test mode.
    Dynamic,
    /// Reserved value.
    Reserved,
}

impl TmcTestMode {
    pub fn from_bits(bits: u8) -> Self {
        match bits & 0x3 {
            0 => TmcTestMode::Clear,
            1 => TmcTestMode::Static,
            3 => TmcTestMode::Dynamic,
            _ => TmcTestMode::Reserved,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            TmcTestMode::Clear => "clear",
            TmcTestMode::Static => "static test",
            TmcTestMode::Dynamic => "dynamic test",
            TmcTestMode::Reserved => "reserved",
        }
    }
}

/// One other network advertised in TMC tuning information (8A variants 6-9).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TmcOtherNetwork {
    pub pi: u16,
    /// Service identifier of the other network, when advertised (variant 9).
    pub service_id: Option<u8>,
    /// Location table number of the other network (variant 9).
    pub location_table: Option<u8>,
    /// Message geographical scope of the other network (variant 9).
    pub scope: Option<TmcScope>,
    /// Alternative-frequency channel codes (variant 6).
    pub frequencies: Vec<u8>,
    /// Tuning frequency channel code (variant 7).
    pub tuning_frequency: Option<u8>,
    /// Mapped frequency channel code (variant 7).
    pub mapped_frequency: Option<u8>,
}

impl TmcOtherNetwork {
    /// Alternative frequencies decoded to MHz (FM channel codes 1..=204).
    pub fn frequencies_mhz(&self) -> Vec<f32> {
        decode_fm_af_frequencies(&self.frequencies)
    }
}

/// TMC service information collected from 3A system-information groups,
/// 8A tuning information and encryption administration groups.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TmcSystemInfo {
    /// Location table number (1..=63) from 3A variant 0.
    pub location_table: Option<u8>,
    /// Location table number before encryption (1..=63), from an encryption
    /// administration group.  Useful to select the right location table once
    /// a received location code has been decrypted externally.
    pub location_table_before_encryption: Option<u8>,
    /// Conditional-access state: `Some(true)` when LTN 0 announced encrypted
    /// location codes.
    pub encrypted: Option<bool>,
    /// Alternative-frequency indicator (AFI) from 3A variant 0.
    pub afi: bool,
    /// Transmission mode bit (M) from 3A variant 0.  Removed by the 2018
    /// revision; retained as received.
    pub mode: bool,
    /// Message geographical scope from 3A variant 0.
    pub scope: TmcScope,
    /// Raw two-bit gap parameter from 3A variant 1.
    pub gap: Option<u8>,
    /// Service identifier (SID) from 3A variant 1 or an administration group.
    pub service_id: Option<u8>,
    /// Location table country code (LTCC) from 3A variant 1.
    pub ltcc: Option<u8>,
    /// Location table extended country code (LTECC) from 3A variant 2.
    pub ltecc: Option<u8>,
    /// Encryption identifier (ENCID) from an encryption administration group.
    pub encryption_id: Option<u8>,
    /// Test state from an encryption administration group.
    pub test_mode: Option<TmcTestMode>,
    /// Service provider name from 8A tuning variants 4 and 5.
    pub service_provider_name: String,
    /// Other networks advertised in 8A tuning variants 6-9.
    pub other_networks: Vec<TmcOtherNetwork>,
}

impl TmcSystemInfo {
    /// True when the service announced encrypted location codes.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted == Some(true)
    }

    /// Gap parameter in seconds (3, 5, 8 or 11), from the raw two-bit value.
    pub fn gap_seconds(&self) -> Option<u8> {
        const GAP_SECONDS: [u8; 4] = [3, 5, 8, 11];
        self.gap
            .and_then(|gap| GAP_SECONDS.get(gap as usize).copied())
    }

    /// Location table to use for received location codes.  When the service is
    /// encrypted the pre-encryption number from the administration group is
    /// preferred.
    pub fn effective_location_table(&self) -> Option<u8> {
        self.location_table_before_encryption
            .or(self.location_table)
    }

    /// Resolve the location table country from LTCC/LTECC, falling back to the
    /// PI country symbol when the service does not transmit an explicit LTCC.
    pub fn country_code(&self, pi_country: u8, fallback_ecc: Option<u8>) -> Option<&'static str> {
        let country = self.ltcc.unwrap_or(pi_country);
        let ecc = self.ltecc.or(fallback_ecc)?;
        rds_country_code(country, ecc)
    }

    fn other_network_mut(&mut self, pi: u16) -> &mut TmcOtherNetwork {
        if let Some(index) = self
            .other_networks
            .iter()
            .position(|network| network.pi == pi)
        {
            return &mut self.other_networks[index];
        }
        self.other_networks.push(TmcOtherNetwork {
            pi,
            ..TmcOtherNetwork::default()
        });
        self.other_networks.last_mut().expect("just pushed")
    }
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

/// An open TMC multi-group message.
#[derive(Clone, Default)]
struct TmcPending {
    continuity_index: u8,
    /// Free-format payloads received so far, in reception order, with the
    /// group sequence indicator each was received under.
    groups: Vec<(u8, u32)>,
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
    /// Current Method-B AF cycle entries, in transmission order.
    af_pending: Vec<AfCode>,
    /// Per-code time base for AF expiry (RDS group counter and list cycle).
    af_seen_group: HashMap<AfCode, u64>,
    af_seen_cycle: HashMap<AfCode, u64>,
    /// Codes announced in the current AF list cycle.
    af_cycle_codes: HashSet<AfCode>,
    af_cycle: u64,
    af_cycle_open: bool,
    /// Last 3A registration for each ODA group, in RDS groups.
    oda_last_group: HashMap<u8, u64>,
    /// Last 3A registration for each ODA group, in wall-clock milliseconds.
    oda_last_ms: HashMap<u8, u64>,
    /// Per-code wall-clock time base for AF expiry.
    af_seen_ms: HashMap<AfCode, u64>,
    /// Injected wall-clock time in milliseconds, when a source is available.
    now_ms: Option<u64>,
    /// Open TMC multi-group message, if a first group has been seen.
    tmc_pending: Option<TmcPending>,
    /// Raw service-provider-name bytes from TMC tuning variants 4 and 5.
    tmc_spn_buf: [u8; 8],
    tmc_spn_mask: u8,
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
            af_pending: Vec::new(),
            af_seen_group: HashMap::new(),
            af_seen_cycle: HashMap::new(),
            af_cycle_codes: HashSet::new(),
            af_cycle: 0,
            af_cycle_open: false,
            oda_last_group: HashMap::new(),
            oda_last_ms: HashMap::new(),
            af_seen_ms: HashMap::new(),
            now_ms: None,
            tmc_pending: None,
            tmc_spn_buf: [b' '; 8],
            tmc_spn_mask: 0,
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
        self.clear_af();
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
        self.oda_last_group.clear();
        self.oda_last_ms.clear();
        self.data.rt_plus = None;
        self.data.tmc = None;
        self.data.tmc_fields.clear();
        self.data.tmc_system = None;
        self.tmc_pending = None;
        self.tmc_spn_buf = [b' '; 8];
        self.tmc_spn_mask = 0;
        self.data.clock = None;
        self.missing_pi = 0;
    }

    /// Inject the current wall-clock time in milliseconds.  When set, AF and
    /// ODA entries expire by elapsed time instead of by RDS group count.
    fn set_now_ms(&mut self, now_ms: Option<u64>) {
        self.now_ms = now_ms;
    }

    fn set_tuned_frequency_mhz(&mut self, mhz: Option<f32>) {
        self.data.tuned_frequency_mhz = mhz.filter(|mhz| mhz.is_finite() && *mhz > 0.0);
    }

    fn set_af_region(&mut self, region: AfRegion) {
        self.data.af_region = region;
    }

    /// Drop AF entries no longer being announced, then forget the bookkeeping
    /// for codes that are gone.  AF entries survive list cycles that omit them
    /// for up to [`AF_EXPIRY_CYCLES`] cycles (and [`AF_EXPIRY_GROUPS`] RDS
    /// groups when a list is never repeated).
    fn prune_af(&mut self) {
        let group = self.group_count;
        let cycle = self.af_cycle;
        let now = self.now_ms;
        {
            let seen_group = &self.af_seen_group;
            let seen_cycle = &self.af_seen_cycle;
            let seen_ms = &self.af_seen_ms;
            self.data.af.retain(|code| {
                // With an injected clock, elapsed time replaces the group
                // count; either way a list cycle that omits a code also ages
                // it out.
                let fresh_age = match (now, seen_ms.get(code)) {
                    (Some(now), Some(&at)) => now.saturating_sub(at) < AF_EXPIRY_MS,
                    _ => seen_group
                        .get(code)
                        .map_or(true, |&at| group.saturating_sub(at) < AF_EXPIRY_GROUPS),
                };
                let fresh_cycle = seen_cycle
                    .get(code)
                    .map_or(true, |&at| cycle.saturating_sub(at) < AF_EXPIRY_CYCLES);
                fresh_age && fresh_cycle
            });
        }
        let present: HashSet<AfCode> = self.data.af.iter().copied().collect();
        self.af_seen_group.retain(|code, _| present.contains(code));
        self.af_seen_cycle.retain(|code, _| present.contains(code));
        self.af_seen_ms.retain(|code, _| present.contains(code));
        let live: HashSet<AfCode> = self
            .af_pending
            .iter()
            .chain(self.data.af.iter())
            .copied()
            .collect();
        self.af_cycle_codes.retain(|code| live.contains(code));
    }

    /// Drop ODA registrations that have not been refreshed in time.
    fn prune_oda(&mut self) {
        let group = self.group_count;
        let now = self.now_ms;
        let seen = &self.oda_last_group;
        let seen_ms = &self.oda_last_ms;
        self.data
            .oda
            .retain(|entry| match (now, seen_ms.get(&entry.group)) {
                (Some(now), Some(&at)) => now.saturating_sub(at) < ODA_EXPIRY_MS,
                _ => seen
                    .get(&entry.group)
                    .map_or(true, |&at| group.saturating_sub(at) < ODA_EXPIRY_GROUPS),
            });
        let present: HashSet<u8> = self.data.oda.iter().map(|entry| entry.group).collect();
        self.oda_last_group
            .retain(|group, _| present.contains(group));
        self.oda_last_ms.retain(|group, _| present.contains(group));
        self.clear_rt_plus_if_unregistered();
    }

    fn prune_stale(&mut self) {
        self.prune_af();
        self.prune_oda();
    }

    fn clear_af(&mut self) {
        self.data.af.clear();
        self.af_pending.clear();
        self.af_seen_group.clear();
        self.af_seen_cycle.clear();
        self.af_seen_ms.clear();
        self.af_cycle_codes.clear();
        self.af_cycle = 0;
        self.af_cycle_open = false;
    }

    fn mark_af_seen(&mut self, code: AfCode) {
        let group = self.group_count;
        let cycle = self.af_cycle;
        self.af_seen_group.insert(code, group);
        self.af_seen_cycle.insert(code, cycle);
        if let Some(now) = self.now_ms {
            self.af_seen_ms.insert(code, now);
        }
        self.af_cycle_codes.insert(code);
    }

    /// Merge the current Method-B cycle into the visible list, keeping older
    /// entries that have not expired yet.
    fn publish_af(&mut self) {
        if self.af_pending.is_empty() {
            return;
        }
        let mut merged = Vec::with_capacity(self.af_pending.len() + self.data.af.len());
        merged.extend(self.af_pending.iter().copied());
        for code in &self.data.af {
            if !merged.contains(code) {
                merged.push(*code);
            }
        }
        self.data.af = merged;
    }

    /// Start a new AF list cycle.  The previous Method-B cycle is published
    /// first so entries from it remain valid until they expire.
    fn begin_af_cycle(&mut self) {
        self.publish_af();
        self.af_cycle = self.af_cycle.saturating_add(1);
        self.af_cycle_codes.clear();
        self.af_pending.clear();
        self.af_cycle_open = true;
        self.prune_af();
    }

    fn rt_plus_registered(&self) -> bool {
        self.data.oda.iter().any(|entry| entry.is_rt_plus())
    }

    fn clear_rt_plus_if_unregistered(&mut self) {
        if !self.rt_plus_registered() {
            self.data.rt_plus = None;
        }
    }

    /// Drop TMC system information when group 8A is explicitly reassigned to a
    /// different ODA.  A missing 3A registration alone does not invalidate the
    /// tuning information, because TMC is also decoded without one.
    fn clear_tmc_system_if_reassigned(&mut self, group: u8, app_id: u16) {
        if group == GROUP_8A && app_id != ODA_TMC {
            self.data.tmc_system = None;
        }
    }

    fn parse_group(&mut self, blocks: [Option<u16>; 4]) {
        // Age out stale AF entries and ODA registrations once per group.
        self.prune_stale();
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

        // Group 3A is the ODA registry itself and is always decoded.
        if group_code == GROUP_3A {
            self.parse_group3a(b, c, d);
            return;
        }

        self.capture_oda_data(group_code, b, c, d, version == 1);
        if self.data.is_oda_group(group_code) && !self.tmc_owns_group(group_code) {
            // The group has been reassigned to an ODA, so blocks C/D are
            // application data and the standard handler must not consume
            // them.  For version-B groups block C is the PI (C').
            return;
        }

        match (group_type, version) {
            (0, _) => self.parse_group0(b, c, d),
            (1, _) => self.parse_group1(version, c, d),
            (2, _) => self.parse_group2(b, version, c, d),
            (4, 0) => self.parse_group4a(b, c, d),
            (8, 0) => self.parse_group8a(b, c, d),
            (10, 0) => self.parse_group10a(b, c, d),
            (14, 0) => self.parse_group14a(b, c, d),
            _ => {}
        }
    }

    /// True when group 8A is registered to TMC (Alert-C) and should still be
    /// decoded by the built-in handler.  8A is also decoded when no ODA
    /// claims it, which covers stations that predate the 3A registration.
    fn tmc_owns_group(&self, group: u8) -> bool {
        group == GROUP_8A && self.data.oda_app_for(group) == Some(ODA_TMC)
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
                let band = if self.data.af_lf_mf {
                    match self.data.af_region {
                        AfRegion::Region1 => AfBand::LfMf,
                        AfRegion::Region2 => AfBand::LfMfRegion2,
                    }
                } else {
                    AfBand::Fm
                };
                let af = AfCode { code, band };
                if af.frequency_khz().is_none() {
                    // Unassigned in the selected region's table.
                    return;
                }
                if self.data.af_method_b {
                    // A Method B list repeats the tuned frequency in every
                    // pair, so keep transmission order (and duplicates) up
                    // to the advertised count.
                    if !self.af_cycle_open {
                        self.begin_af_cycle();
                    }
                    let limit = self
                        .data
                        .af_count
                        .unwrap_or(MAX_AF_CODES as u8)
                        .min(MAX_AF_CODES as u8) as usize;
                    if self.af_pending.len() < limit {
                        self.af_pending.push(af);
                        self.mark_af_seen(af);
                        self.publish_af();
                        if self.data.af_count == Some(self.af_pending.len() as u8) {
                            self.af_cycle_open = false;
                        }
                    }
                } else {
                    // Method A has no header.  A repeat of the list's first
                    // entry marks the start of the next cycle; entries are
                    // deduplicated and persist until they expire.
                    if self.data.af.first() == Some(&af) && self.af_cycle_codes.contains(&af) {
                        self.begin_af_cycle();
                    }
                    self.mark_af_seen(af);
                    if self.data.af.len() < MAX_AF_CODES && !self.data.af.contains(&af) {
                        self.data.af.push(af);
                    }
                }
            }
            205 => {} // filler
            224 => {
                // No AF exists.
                self.clear_af();
                self.data.af_method_b = false;
                self.data.af_count = Some(0);
                self.data.af_lf_mf = false;
            }
            225..=249 => {
                // AF Method B header: a new cycle starts and the count
                // includes the tuned frequency.  Older entries are published
                // first and expire if the new list does not repeat them.
                self.begin_af_cycle();
                self.data.af_method_b = true;
                self.data.af_count = Some(code - 224);
                self.data.af_lf_mf = false;
            }
            250 => {
                // LF/MF frequencies follow.  When the marker starts a list it
                // begins a new cycle; when it follows an AF-count header the
                // header's limit still applies.  Codes already in the list
                // keep their band and table.
                let restart = !self.data.af_method_b
                    || !self.af_cycle_open
                    || (self.data.af_count.is_none() && !self.af_pending.is_empty());
                if restart {
                    self.begin_af_cycle();
                    self.data.af_count = None;
                }
                self.data.af_method_b = true;
                self.data.af_lf_mf = true;
            }
            _ => {}
        }
    }

    fn parse_group3a(&mut self, b: u16, c: Option<u16>, d: Option<u16>) {
        // Block D carries the application id and is required; a missing block
        // C only means the application message is not refreshed.
        let d = match d {
            Some(d) => d,
            None => return,
        };
        let group = (b & 0x1f) as u8;
        // 3A is the registry itself and cannot be reassigned to an ODA.
        if group == GROUP_3A {
            return;
        }
        if d == 0 {
            // Application 0 means the group is not assigned to an ODA.
            self.data.oda.retain(|entry| entry.group != group);
            self.oda_last_group.remove(&group);
            self.clear_rt_plus_if_unregistered();
            self.clear_tmc_system_if_reassigned(group, 0);
            return;
        }
        if let Some(entry) = self.data.oda.iter_mut().find(|entry| entry.group == group) {
            if entry.app_id != d {
                // A different application owns the group now, so the old
                // application's payload is stale.
                entry.last_data = None;
            }
            entry.app_id = d;
            if let Some(c) = c {
                entry.message = c;
            }
        } else {
            self.data.oda.push(OdaEntry {
                group,
                app_id: d,
                message: c.unwrap_or(0),
                last_data: None,
            });
            self.data.oda.sort_by_key(|entry| entry.group);
        }
        self.oda_last_group.insert(group, self.group_count);
        if let Some(now) = self.now_ms {
            self.oda_last_ms.insert(group, now);
        }
        if d == ODA_TMC {
            if let Some(message) = c {
                self.parse_tmc_system_info(message);
            }
        }
        self.clear_rt_plus_if_unregistered();
        self.clear_tmc_system_if_reassigned(group, d);
    }

    /// Decode the TMC system information carried in the message bits of a 3A
    /// group registered to [`ODA_TMC`] (ISO 14819-1).
    fn parse_tmc_system_info(&mut self, message: u16) {
        match (message >> 14) & 0x3 {
            0 => {
                let ltn = ((message >> 6) & 0x3f) as u8;
                let info = self.tmc_system_mut();
                // LTN 0 means the service encrypts its location codes.
                info.encrypted = Some(ltn == 0);
                if ltn != 0 {
                    info.location_table = Some(ltn);
                }
                info.afi = message & 0x20 != 0;
                info.mode = message & 0x10 != 0;
                info.scope = TmcScope::from_bits((message & 0x0f) as u8);
            }
            1 => {
                let gap = ((message >> 12) & 0x3) as u8;
                let service_id = ((message >> 6) & 0x3f) as u8;
                let ltcc = (message & 0x0f) as u8;
                let info = self.tmc_system_mut();
                info.gap = Some(gap);
                info.service_id = Some(service_id);
                if ltcc != 0 {
                    info.ltcc = Some(ltcc);
                }
            }
            2 => {
                let ltecc = (message & 0xff) as u8;
                if ltecc != 0 {
                    self.tmc_system_mut().ltecc = Some(ltecc);
                }
            }
            _ => {}
        }
    }

    fn tmc_system_mut(&mut self) -> &mut TmcSystemInfo {
        self.data
            .tmc_system
            .get_or_insert_with(TmcSystemInfo::default)
    }

    fn capture_oda_data(
        &mut self,
        group: u8,
        b: u16,
        c: Option<u16>,
        d: Option<u16>,
        version_b: bool,
    ) {
        let mut is_rt_plus = false;
        let mut rt_plus = None;
        if let Some(entry) = self.data.oda.iter_mut().find(|entry| entry.group == group) {
            entry.last_data = Some(OdaPayload {
                block_b: b,
                // In a version-B group block C is the PI (C'), not data.
                block_c: if version_b { None } else { c },
                block_d: d,
                version_b,
            });
            if entry.is_rt_plus() {
                is_rt_plus = true;
                rt_plus = entry
                    .last_data
                    .as_ref()
                    .and_then(|payload| payload.rt_plus());
            }
        }
        if is_rt_plus && !version_b {
            // RT+ is defined for version-A groups only (RDS Forum R06/040;
            // "only type A groups are used").  A version-B group in an
            // RT+-assigned group therefore carries no tags and must not
            // replace the tags from the last valid version-A message.
            self.data.rt_plus = rt_plus;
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
                // RT+ markers point into the RadioText message that was
                // current when they were transmitted.
                self.data.rt_plus = None;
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

    /// Decode the basic Alert-C fields of a TMC group 8A and frame
    /// multi-group messages.
    ///
    /// The first group of a multi-group message carries the same basic fields
    /// as a single-group message; later groups carry a 28-bit free-format
    /// chunk (12 bits from block C and all of block D) plus a group sequence
    /// indicator.  The sequence completes when the last group's GSI is zero.
    fn parse_group8a(&mut self, b: u16, c: Option<u16>, d: Option<u16>) {
        let (c, d) = match (c, d) {
            (Some(c), Some(d)) => (c, d),
            // A TMC message is unusable without both data blocks.
            _ => return,
        };
        let raw = (((b & 0x1f) as u64) << 32) | ((c as u64) << 16) | d as u64;
        let tuning = (b & 0x10) != 0;
        let single = (b & 0x08) != 0;
        let dp = (b & 0x07) as u8;
        let variant = (b & 0x0f) as u8;

        // An encryption administration group has all five low bits (T, F and
        // the DP/CI field) cleared.  It carries ENCID, SID, test state and the
        // location table number before encryption.
        if b & 0x1f == 0 {
            self.parse_tmc_encryption_group(c, d);
            return;
        }

        // T = 1 selects tuning information: service-provider name (variants
        // 4 and 5) or other-network data (variants 6-9).  It is not a user
        // message.
        if tuning {
            self.parse_tmc_tuning(variant, c, d);
            return;
        }

        // A continuation group of an open multi-group message carries the
        // sequence flags and free-format data instead of the basic fields.
        // The first group of a multi-group message has the block-C top bit
        // set as its first-group flag; later groups clear it and use the top
        // two bits plus the 2-bit GSI for framing.
        if !single && (c & 0x8000) == 0 {
            if let Some(mut pending) = self.tmc_pending.take() {
                if pending.continuity_index == dp {
                    let gsi = ((c >> 12) & 0x3) as u8;
                    let free = (((c & 0x0fff) as u32) << 16) | d as u32;
                    if pending.groups.len() < MAX_TMC_GROUPS {
                        pending.groups.push((gsi, free));
                    }
                    if gsi == 0 {
                        self.data.tmc_fields = decode_tmc_fields(&pending.groups);
                    } else {
                        self.tmc_pending = Some(pending);
                    }
                    return;
                }
                // A new continuity index starts a different message.
            }
            // The first group of this message was missed, so there is no
            // usable event/location data in a continuation group.
            self.tmc_pending = None;
            return;
        }

        let encrypted = self
            .data
            .tmc_system
            .as_ref()
            .is_some_and(TmcSystemInfo::is_encrypted);
        let message = TmcMessage {
            raw,
            tuning_information: tuning,
            single_group: single,
            duration_persistence: dp,
            // The diversion bit is only defined for single-group messages.
            diversion: single && (c & 0x8000) != 0,
            direction: if (c & 0x4000) != 0 {
                TmcDirection::Negative
            } else {
                TmcDirection::Positive
            },
            extent: ((c >> 11) & 0x7) as u8,
            event: c & 0x07ff,
            location: d,
            location_encrypted: encrypted,
        };

        self.data.tmc = Some(message);
        if single {
            self.tmc_pending = None;
            self.data.tmc_fields.clear();
        } else {
            // First group of a multi-group message; the optional content
            // arrives in the following groups.
            self.data.tmc_fields.clear();
            self.tmc_pending = Some(TmcPending {
                continuity_index: dp,
                groups: Vec::new(),
            });
        }
    }

    /// Decode a TMC encryption administration group (ISO 14819-6).
    ///
    /// Block C carries the three-bit encryption variant (0 for this group),
    /// the two-bit test state, the six-bit service identifier and the
    /// five-bit encryption identifier.  Block D carries the location table
    /// number before encryption (LTNBE).  The actual location decryption needs
    /// the provider's service key table, which is not broadcast.
    fn parse_tmc_encryption_group(&mut self, c: u16, d: u16) {
        if (c >> 13) & 0x7 != 0 {
            return;
        }
        let test = ((c >> 11) & 0x3) as u8;
        let service_id = ((c >> 5) & 0x3f) as u8;
        let encryption_id = (c & 0x1f) as u8;
        let location_table = ((d >> 10) & 0x3f) as u8;
        let info = self.tmc_system_mut();
        info.encrypted = Some(true);
        info.service_id = Some(service_id);
        info.encryption_id = Some(encryption_id);
        info.test_mode = Some(TmcTestMode::from_bits(test));
        if location_table != 0 {
            info.location_table_before_encryption = Some(location_table);
        }
    }

    /// Decode TMC tuning information from an 8A group with T = 1.
    fn parse_tmc_tuning(&mut self, variant: u8, c: u16, d: u16) {
        match variant {
            4 | 5 => {
                let pos = 4 * (variant as usize - 4);
                self.tmc_spn_buf[pos] = text_char((c >> 8) as u8);
                self.tmc_spn_buf[pos + 1] = text_char(c as u8);
                self.tmc_spn_buf[pos + 2] = text_char((d >> 8) as u8);
                self.tmc_spn_buf[pos + 3] = text_char(d as u8);
                self.tmc_spn_mask |= 0x0f << pos;
                if self.tmc_spn_mask == 0xff {
                    let name = decode_text(&self.tmc_spn_buf, false);
                    self.tmc_system_mut().service_provider_name = name;
                }
            }
            6 => {
                // Two alternative-frequency codes and the other network's PI.
                if d == 0 {
                    return;
                }
                let info = self.tmc_system_mut();
                let network = info.other_network_mut(d);
                for code in [(c >> 8) as u8, c as u8] {
                    if (1..=204).contains(&code) && !network.frequencies.contains(&code) {
                        network.frequencies.push(code);
                    }
                }
            }
            7 => {
                if d == 0 {
                    return;
                }
                let (tuning, mapped) = ((c >> 8) as u8, c as u8);
                let network = self.tmc_system_mut().other_network_mut(d);
                if (1..=204).contains(&tuning) {
                    network.tuning_frequency = Some(tuning);
                }
                if (1..=204).contains(&mapped) {
                    network.mapped_frequency = Some(mapped);
                }
            }
            8 => {
                // One or two PI codes of other networks carrying this service.
                for pi in [c, d] {
                    if pi != 0 {
                        self.tmc_system_mut().other_network_mut(pi);
                    }
                }
            }
            9 => {
                // Location table, scope and service ID of another network.
                if d == 0 {
                    return;
                }
                let location_table = ((c >> 10) & 0x3f) as u8;
                let scope = TmcScope::from_bits(((c >> 6) & 0x0f) as u8);
                let service_id = (c & 0x3f) as u8;
                let network = self.tmc_system_mut().other_network_mut(d);
                network.service_id = Some(service_id);
                network.scope = Some(scope);
                if location_table != 0 {
                    network.location_table = Some(location_table);
                }
            }
            _ => {}
        }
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

/// Parse the optional-content stream of a TMC multi-group message.
///
/// Each group contributes a 28-bit free-format chunk.  Concatenated in
/// reception order, the stream is a sequence of four-bit labels followed by
/// the label's fixed-length value (ISO 14819-1).  A zero label with a zero
/// value marks the end of the data; a separator or reserved label has no
/// value.
fn decode_tmc_fields(groups: &[(u8, u32)]) -> Vec<TmcField> {
    let mut bits: Vec<bool> = Vec::with_capacity(groups.len() * 28);
    for &(_, free) in groups {
        for i in (0..28).rev() {
            bits.push((free >> i) & 1 != 0);
        }
    }

    let mut fields = Vec::new();
    let mut pos = 0usize;
    while pos + 4 <= bits.len() {
        let mut label = 0u8;
        for _ in 0..4 {
            label = (label << 1) | bits[pos] as u8;
            pos += 1;
        }
        let len = TMC_FIELD_LENGTHS[label as usize] as usize;
        if len == 0 {
            // Separator and reserved labels carry no value.
            continue;
        }
        if pos + len > bits.len() {
            break;
        }
        let mut value = 0u32;
        for _ in 0..len {
            value = (value << 1) | bits[pos] as u32;
            pos += 1;
        }
        if label == 0 && value == 0 {
            break;
        }
        fields.push(TmcField {
            label,
            name: TMC_FIELD_NAMES[label as usize],
            value,
        });
    }
    fields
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

/// Wall-clock source used to age AF and ODA state.
type ClockFn = Box<dyn FnMut() -> u64 + Send>;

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
    /// Optional injected wall-clock source, sampled once per completed group.
    clock: Option<ClockFn>,
    /// Last sampled wall-clock time in milliseconds.
    now_ms: Option<u64>,
    /// Group count at the last clock sample, so the source is polled only
    /// when a group has actually been decoded.
    last_clock_groups: u64,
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
            clock: None,
            now_ms: None,
            last_clock_groups: 0,
        }
    }

    pub fn reset(&mut self) {
        self.lp = Complex32::new(0.0, 0.0);
        self.phase_avg = Complex32::new(0.0, 0.0);
        let tuned = self
            .pipelines
            .first()
            .and_then(|p| p.data.tuned_frequency_mhz);
        let region = self
            .pipelines
            .first()
            .map(|p| p.data.af_region)
            .unwrap_or_default();
        for p in &mut self.pipelines {
            let phase = p.phase;
            let skip_first = p.skip_first;
            *p = Pipeline::with_parity(phase, skip_first);
            p.data.tuned_frequency_mhz = tuned;
            p.data.af_region = region;
            p.set_now_ms(self.now_ms);
        }
        self.last_clock_groups = 0;
    }

    /// Inject a wall-clock source returning milliseconds since an arbitrary
    /// epoch.  It is sampled once per completed RDS group and drives AF and
    /// ODA expiry, replacing the group-count fallback.  The closure runs on
    /// the decoding thread; keep it cheap.
    pub fn set_time_source<F>(&mut self, source: F)
    where
        F: FnMut() -> u64 + Send + 'static,
    {
        self.clock = Some(Box::new(source));
        self.sample_clock();
        let now = self.now_ms;
        for p in &mut self.pipelines {
            p.set_now_ms(now);
        }
        self.last_clock_groups = self.pipelines[self.best].group_count;
    }

    /// Remove an injected wall-clock source.  Expiry falls back to the
    /// group-count time base.
    pub fn clear_time_source(&mut self) {
        self.clock = None;
        self.now_ms = None;
        for p in &mut self.pipelines {
            p.set_now_ms(None);
        }
    }

    /// Inject an explicit wall-clock value in milliseconds.  This is for
    /// hosts that already own a clock and for tests.  An active source set
    /// with [`RdsDecoder::set_time_source`] takes precedence at the next
    /// completed group.
    pub fn set_wall_clock_ms(&mut self, now_ms: Option<u64>) {
        self.now_ms = now_ms;
        for p in &mut self.pipelines {
            p.set_now_ms(now_ms);
        }
        self.last_clock_groups = self.pipelines[self.best].group_count;
    }

    /// Current wall-clock time in milliseconds, when one is available.
    pub fn wall_clock_ms(&self) -> Option<u64> {
        self.now_ms
    }

    fn sample_clock(&mut self) {
        if let Some(clock) = self.clock.as_mut() {
            self.now_ms = Some(clock());
        }
    }

    /// Poll the injected clock when a group has been decoded, then hand the
    /// time to every pipeline so expiry sees a consistent value.
    fn poll_clock(&mut self) {
        if self.clock.is_none() {
            return;
        }
        let groups = self.pipelines[self.best].group_count;
        if groups == self.last_clock_groups {
            return;
        }
        self.last_clock_groups = groups;
        self.sample_clock();
        let now = self.now_ms;
        for p in &mut self.pipelines {
            p.set_now_ms(now);
        }
    }

    /// Record the frequency the receiver is tuned to so AF Method B lists can
    /// be resolved into same-programme and regional-variant alternatives.
    /// Pass `None` to clear it.
    pub fn set_tuned_frequency_mhz(&mut self, mhz: Option<f32>) {
        for p in &mut self.pipelines {
            p.set_tuned_frequency_mhz(mhz);
        }
    }

    /// Select the ITU region used to interpret newly received LF/MF AF codes.
    /// The default is [`AfRegion::Region1`] (9 kHz, Europe/Africa/Asia); use
    /// [`AfRegion::Region2`] for the Americas 10 kHz MF table.
    pub fn set_af_region(&mut self, region: AfRegion) {
        for p in &mut self.pipelines {
            p.set_af_region(region);
        }
    }

    /// Region currently used for new LF/MF AF codes.
    pub fn af_region(&self) -> AfRegion {
        self.data().af_region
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
        self.poll_clock();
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

    /// Feed the two AF codes carried in block C of a 0A group.
    fn feed_af_pair(pipeline: &mut Pipeline, pi: u16, first: u8, second: u8) {
        let group = vec![
            (pi, Offset::A),
            (block_b(0, 0, true, 10, 0), Offset::B),
            (((first as u16) << 8) | second as u16, Offset::C),
            (0, Offset::D),
        ];
        feed_group(pipeline, &group);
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
        assert_eq!(pipeline.data.af_codes(), vec![95, 100]);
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
        assert_eq!(pipeline.data.af_codes(), vec![95, 100]);
        assert_eq!(pipeline.data.af_frequencies_mhz(), vec![97.0, 97.5]);
        assert!(pipeline.data.tp);
        assert_eq!(pipeline.data.pty, 10);
        assert_eq!(pipeline.data.last_group, Some(0));
    }

    #[test]
    fn af_special_codes_and_lf_mf_marker() {
        let mut pipeline = Pipeline::new(0.0);
        // 205 filler and 224 no-AF clear the list.
        feed_af_pair(&mut pipeline, 0x1234, 205, 224);
        assert_eq!(pipeline.data.af_count, Some(0));
        assert!(!pipeline.data.af_method_b);
        assert!(pipeline.data.af.is_empty());

        // 226 is a Method B header advertising two AFs; 250 makes the two
        // codes that follow LF/MF frequencies.
        feed_af_pair(&mut pipeline, 0x1234, 226, 250);
        assert!(pipeline.data.af_method_b);
        assert_eq!(pipeline.data.af_count, Some(2));
        assert!(pipeline.data.af_lf_mf);
        feed_af_pair(&mut pipeline, 0x1234, 1, 2);
        assert_eq!(pipeline.data.af_codes(), vec![1, 2]);
        assert_eq!(
            pipeline.data.af,
            vec![
                AfCode {
                    code: 1,
                    band: AfBand::LfMf
                },
                AfCode {
                    code: 2,
                    band: AfBand::LfMf
                },
            ]
        );
        // LF/MF code 1 is 153 kHz and code 2 is 162 kHz, not 87.6/87.7 MHz.
        assert_eq!(pipeline.data.af_frequencies_khz(), vec![153, 162]);
        assert_eq!(pipeline.data.af_frequencies_mhz(), vec![0.153, 0.162]);
    }

    #[test]
    fn lf_mf_af_code_table_ranges() {
        assert_eq!(
            AfCode {
                code: 1,
                band: AfBand::Fm
            }
            .frequency_khz(),
            Some(87_600)
        );
        assert_eq!(
            AfCode {
                code: 204,
                band: AfBand::Fm
            }
            .frequency_khz(),
            Some(107_900)
        );
        assert_eq!(
            AfCode {
                code: 1,
                band: AfBand::LfMf
            }
            .frequency_khz(),
            Some(153)
        );
        assert_eq!(
            AfCode {
                code: 15,
                band: AfBand::LfMf
            }
            .frequency_khz(),
            Some(279)
        );
        assert_eq!(
            AfCode {
                code: 16,
                band: AfBand::LfMf
            }
            .frequency_khz(),
            Some(531)
        );
        assert_eq!(
            AfCode {
                code: 100,
                band: AfBand::LfMf
            }
            .frequency_khz(),
            Some(1_287)
        );
        assert_eq!(
            AfCode {
                code: 135,
                band: AfBand::LfMf
            }
            .frequency_khz(),
            Some(1_602)
        );
        assert_eq!(
            AfCode {
                code: 136,
                band: AfBand::LfMf
            }
            .frequency_khz(),
            None
        );
        assert_eq!(
            AfCode {
                code: 0,
                band: AfBand::Fm
            }
            .frequency_khz(),
            None
        );
        // ITU region 2 MF table (10 kHz): 17..=133 -> 540..=1700 kHz.
        assert_eq!(
            AfCode {
                code: 17,
                band: AfBand::LfMfRegion2
            }
            .frequency_khz(),
            Some(540)
        );
        assert_eq!(
            AfCode {
                code: 18,
                band: AfBand::LfMfRegion2
            }
            .frequency_khz(),
            Some(550)
        );
        assert_eq!(
            AfCode {
                code: 133,
                band: AfBand::LfMfRegion2
            }
            .frequency_khz(),
            Some(1700)
        );
        assert_eq!(
            AfCode {
                code: 16,
                band: AfBand::LfMfRegion2
            }
            .frequency_khz(),
            None
        );
        assert_eq!(
            AfCode {
                code: 134,
                band: AfBand::LfMfRegion2
            }
            .frequency_khz(),
            None
        );
    }

    #[test]
    fn lf_mf_marker_can_start_a_list() {
        let mut pipeline = Pipeline::new(0.0);
        // No AF-count header: code 250 on its own starts an LF/MF list.
        feed_af_pair(&mut pipeline, 0x1234, 250, 1);
        feed_af_pair(&mut pipeline, 0x1234, 16, 205);
        assert!(pipeline.data.af_method_b);
        assert_eq!(pipeline.data.af_count, None);
        assert!(pipeline.data.af_lf_mf);
        assert_eq!(pipeline.data.af_frequencies_khz(), vec![153, 531]);
    }

    #[test]
    fn af_mixed_fm_and_lf_mf_bands_keep_positions() {
        let mut pipeline = Pipeline::new(0.0);
        // Two AFs: the first is FM code 95 (97.0 MHz), then an LF/MF marker
        // and code 1 (153 kHz).
        for (first, second) in [(226, 95), (250, 1)] {
            feed_af_pair(&mut pipeline, 0x1234, first, second);
        }
        assert_eq!(pipeline.data.af_frequencies_khz(), vec![97_000, 153]);
    }

    #[test]
    fn af_method_b_pairs_ascending_and_descending() {
        let mut pipeline = Pipeline::new(0.0);
        // YLE Helsinki-style Method B list: header 247 = 23 AFs, the tuned
        // 94.0 MHz frequency followed by eleven (tuned, alternative) pairs.
        // Ascending pairs carry the same programme; descending pairs carry a
        // regional variant.
        let codes: [u8; 24] = [
            247, 65, // header, tuned 94.0
            65, 95, // 94.0 -> 97.0, same programme
            68, 65, // 94.3 -> 94.0 descending, regional variant
            85, 65, // 96.0 -> 94.0 descending, regional variant
            28, 65, // 90.3 -> 94.0, same programme
            104, 65, // 97.9 -> 94.0 descending, regional variant
            94, 65, // 96.9 -> 94.0 descending, regional variant
            65, 75, // 94.0 -> 95.0, same programme
            65, 86, // 94.0 -> 96.1, same programme
            203, 65, // 107.8 -> 94.0 descending, regional variant
            183, 65, // 105.8 -> 94.0 descending, regional variant
            65, 116, // 94.0 -> 99.1, same programme
        ];
        for pair in codes.chunks_exact(2) {
            feed_af_pair(&mut pipeline, 0x6403, pair[0], pair[1]);
        }

        assert!(pipeline.data.af_method_b);
        assert_eq!(pipeline.data.af_count, Some(23));
        assert_eq!(pipeline.data.af.len(), 23);

        let pairs = pipeline.data.af_method_b_pairs();
        assert_eq!(pairs.len(), 11);
        assert!(pairs
            .iter()
            .all(|pair| pair.tuned.frequency_khz() == Some(94_000)));

        let khz = |role: AfRole| -> Vec<u32> {
            pairs
                .iter()
                .filter(|pair| pair.role == role)
                .map(|pair| pair.alternative.frequency_khz().unwrap())
                .collect()
        };
        assert_eq!(
            khz(AfRole::SameProgramme),
            vec![97_000, 90_300, 95_000, 96_100, 99_100]
        );
        assert_eq!(
            khz(AfRole::RegionalVariant),
            vec![94_300, 96_000, 97_900, 96_900, 107_800, 105_800]
        );
        assert_eq!(
            pipeline
                .data
                .af_same_programme()
                .iter()
                .map(|code| code.frequency_khz().unwrap())
                .collect::<Vec<_>>(),
            vec![97_000, 90_300, 95_000, 96_100, 99_100]
        );
        assert_eq!(
            pipeline
                .data
                .af_regional_variants()
                .iter()
                .map(|code| code.frequency_khz().unwrap())
                .collect::<Vec<_>>(),
            vec![94_300, 96_000, 97_900, 96_900, 107_800, 105_800]
        );

        // The tuned-relative list puts same-programme AFs first, then
        // regional variants, and never repeats the tuned frequency.
        pipeline.data.tuned_frequency_mhz = Some(94.0);
        let alternatives = pipeline.data.af_alternatives();
        assert_eq!(
            alternatives
                .iter()
                .map(|entry| entry.code.frequency_khz().unwrap())
                .collect::<Vec<_>>(),
            vec![
                97_000, 90_300, 95_000, 96_100, 99_100, 94_300, 96_000, 97_900, 96_900, 107_800,
                105_800
            ]
        );
        assert_eq!(
            alternatives
                .iter()
                .map(|entry| entry.role)
                .collect::<Vec<_>>(),
            vec![
                AfRole::SameProgramme,
                AfRole::SameProgramme,
                AfRole::SameProgramme,
                AfRole::SameProgramme,
                AfRole::SameProgramme,
                AfRole::RegionalVariant,
                AfRole::RegionalVariant,
                AfRole::RegionalVariant,
                AfRole::RegionalVariant,
                AfRole::RegionalVariant,
                AfRole::RegionalVariant,
            ]
        );

        // A tuning that is not in the list cannot be related to the pairs.
        let unrelated = pipeline.data.af_alternatives_for(Some(89.3));
        assert_eq!(unrelated.len(), 12);
        assert!(unrelated.iter().all(|entry| entry.role == AfRole::Unpaired));
    }

    #[test]
    fn af_method_a_stays_unpaired() {
        let mut pipeline = Pipeline::new(0.0);
        feed_af_pair(&mut pipeline, 0x1234, 95, 100);
        assert!(!pipeline.data.af_method_b);
        assert!(pipeline.data.af_method_b_pairs().is_empty());
        let alternatives = pipeline.data.af_alternatives_for(Some(97.5));
        assert_eq!(alternatives.len(), 1);
        assert_eq!(alternatives[0].code.frequency_khz(), Some(97_000));
        assert_eq!(alternatives[0].role, AfRole::Unpaired);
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
        let payload = pipeline.data.oda_payload(22).expect("ODA payload");
        assert_eq!(payload.block_b, block_b(11, 0, false, 0, 0x1f));
        assert_eq!(payload.block_b_low(), 0x1f);
        assert_eq!(payload.block_c, Some(0xabcd));
        assert_eq!(payload.block_d, Some(0xef01));
        assert!(!payload.version_b);
        assert_eq!(payload.bit_len(), 37);
        assert!(payload.is_complete());
        assert_eq!(payload.bits(), (0x1fu64 << 32) | (0xabcd << 16) | 0xef01);
        assert!(pipeline.data.is_oda_group(22));

        // Re-registering the same application keeps the captured payload.
        let group = vec![
            (0x1234, Offset::A),
            (block_b(3, 0, false, 0, 22), Offset::B),
            (0x5678, Offset::C),
            (0x4bd7, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.oda[0].app_id, 0x4bd7);
        assert_eq!(pipeline.data.oda[0].message, 0x5678);
        assert!(pipeline.data.oda[0].last_data.is_some());

        // A different application owns the group now, so the old payload is
        // stale and must be dropped.
        let group = vec![
            (0x1234, Offset::A),
            (block_b(3, 0, false, 0, 22), Offset::B),
            (0x5678, Offset::C),
            (0x1234, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert_eq!(pipeline.data.oda[0].app_id, 0x1234);
        assert!(pipeline.data.oda[0].last_data.is_none());

        // New PI clears the ODA registry.
        feed_group(&mut pipeline, &group0(0x9999, 0, b"AB", None, false));
        assert!(pipeline.data.oda.is_empty());
    }

    fn register_oda(pipeline: &mut Pipeline, group: u8, app_id: u16) {
        register_oda_with_message(pipeline, group, app_id, 0);
    }

    fn register_oda_with_message(pipeline: &mut Pipeline, group: u8, app_id: u16, message: u16) {
        let assignment = vec![
            (0x1234, Offset::A),
            (block_b(3, 0, false, 0, group as u16), Offset::B),
            (message, Offset::C),
            (app_id, Offset::D),
        ];
        feed_group(pipeline, &assignment);
    }

    #[test]
    fn oda_reassignment_suppresses_builtin_group_handler() {
        let mut pipeline = Pipeline::new(0.0);
        // 10A (group code 20) would normally carry PTYN; reassign it to an
        // ODA and verify the built-in handler no longer consumes blocks C/D.
        register_oda(&mut pipeline, 20, 0x4bd7);
        assert_eq!(pipeline.data.oda_app_for(20), Some(0x4bd7));

        let group = vec![
            (0x1234, Offset::A),
            (block_b(10, 0, false, 0, 0x1f), Offset::B),
            (0x5350, Offset::C), // "SP"
            (0x4f52, Offset::D), // "OR"
        ];
        feed_group(&mut pipeline, &group);
        assert!(pipeline.data.ptyn.is_empty());
        let payload = pipeline.data.oda_payload(20).expect("ODA payload");
        assert_eq!(payload.block_b_low(), 0x1f);
        assert_eq!(payload.block_c, Some(0x5350));
        assert_eq!(payload.block_d, Some(0x4f52));
    }

    #[test]
    fn oda_version_b_payload_omits_pi_block() {
        let mut pipeline = Pipeline::new(0.0);
        // 11B (group code 23) is a valid ODA group.
        register_oda(&mut pipeline, 23, 0x1234);

        let group = vec![
            (0x1234, Offset::A),
            (block_b(11, 1, false, 0, 0x05), Offset::B),
            // In a version-B group block C is the PI (C'), not ODA data.
            (0x1234, Offset::CPrime),
            (0xabcd, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        let payload = pipeline.data.oda_payload(23).expect("ODA payload");
        assert!(payload.version_b);
        assert_eq!(payload.block_c, None);
        assert_eq!(payload.block_b_low(), 0x05);
        assert_eq!(payload.bit_len(), 21);
        assert!(payload.is_complete());
        assert_eq!(payload.bits(), (0x05u64 << 16) | 0xabcd);
        assert_eq!(pipeline.data.pi, 0x1234);
    }

    #[test]
    fn decoder_tuned_frequency_survives_reset() {
        let mut decoder = RdsDecoder::new(1_200_000.0);
        decoder.set_tuned_frequency_mhz(Some(94.0));
        assert_eq!(decoder.data().tuned_frequency_mhz, Some(94.0));
        decoder.reset();
        assert_eq!(decoder.data().tuned_frequency_mhz, Some(94.0));
        decoder.set_tuned_frequency_mhz(None);
        assert_eq!(decoder.data().tuned_frequency_mhz, None);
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

    /// Feed `count` groups that carry no AF or ODA data, advancing the
    /// decoder's group age.
    fn feed_filler_groups(pipeline: &mut Pipeline, count: u64) {
        for _ in 0..count {
            feed_group(pipeline, &group0(0x1234, 0, b"AB", None, false));
        }
    }

    #[test]
    fn af_region2_uses_10khz_mf_table() {
        let mut pipeline = Pipeline::new(0.0);
        pipeline.set_af_region(AfRegion::Region2);
        // 250 starts an LF/MF list; region 2 assigns codes 17..=133 to
        // 540..=1700 kHz in 10 kHz steps.
        feed_af_pair(&mut pipeline, 0x1234, 250, 17);
        feed_af_pair(&mut pipeline, 0x1234, 18, 133);
        assert_eq!(pipeline.data.af_codes(), vec![17, 18, 133]);
        assert_eq!(pipeline.data.af_frequencies_khz(), vec![540, 550, 1700]);
        assert!(pipeline
            .data
            .af
            .iter()
            .all(|code| code.band == AfBand::LfMfRegion2));

        // LF codes and the unassigned ends of the region-2 table are dropped.
        feed_af_pair(&mut pipeline, 0x1234, 16, 134);
        assert_eq!(pipeline.data.af_codes(), vec![17, 18, 133]);
    }

    #[test]
    fn af_region_switch_keeps_existing_code_bands() {
        let mut pipeline = Pipeline::new(0.0);
        feed_af_pair(&mut pipeline, 0x1234, 250, 16);
        assert_eq!(pipeline.data.af_frequencies_khz(), vec![531]);

        pipeline.set_af_region(AfRegion::Region2);
        feed_af_pair(&mut pipeline, 0x1234, 17, 205);
        // The earlier region-1 code is still 531 kHz; the new region-2 code
        // is 540 kHz (region-1 code 17 would be 540 kHz too, hence code 18
        // below distinguishes the tables).
        feed_af_pair(&mut pipeline, 0x1234, 18, 205);
        assert_eq!(pipeline.data.af_frequencies_khz(), vec![531, 540, 550]);
        assert_eq!(pipeline.data.af[0].band, AfBand::LfMf);
        assert_eq!(pipeline.data.af[1].band, AfBand::LfMfRegion2);
        assert_eq!(pipeline.data.af[2].band, AfBand::LfMfRegion2);
    }

    #[test]
    fn af_region_defaults_to_region1() {
        assert_eq!(RdsData::default().af_region, AfRegion::Region1);
        let mut pipeline = Pipeline::new(0.0);
        feed_af_pair(&mut pipeline, 0x1234, 250, 18);
        assert_eq!(pipeline.data.af_frequencies_khz(), vec![549]);
    }

    #[test]
    fn decoder_af_region_survives_reset() {
        let mut decoder = RdsDecoder::new(1_200_000.0);
        assert_eq!(decoder.af_region(), AfRegion::Region1);
        decoder.set_af_region(AfRegion::Region2);
        decoder.reset();
        assert_eq!(decoder.af_region(), AfRegion::Region2);
    }

    #[test]
    fn af_method_b_entries_persist_then_expire_across_cycles() {
        let mut pipeline = Pipeline::new(0.0);
        // Three-entry Method-B list: tuned 94.0, then the pair 94.0/97.0.
        feed_af_pair(&mut pipeline, 0x1234, 227, 65);
        feed_af_pair(&mut pipeline, 0x1234, 65, 95);
        assert_eq!(pipeline.data.af_count, Some(3));
        assert_eq!(pipeline.data.af_codes(), vec![65, 65, 95]);

        // The next cycle omits 97.0; the entry persists across the cycle.
        feed_af_pair(&mut pipeline, 0x1234, 227, 65);
        feed_af_pair(&mut pipeline, 0x1234, 65, 100);
        assert!(pipeline.data.af_codes().contains(&95));

        // Two more cycles without it exceed AF_EXPIRY_CYCLES and drop it.
        for _ in 0..2 {
            feed_af_pair(&mut pipeline, 0x1234, 227, 65);
            feed_af_pair(&mut pipeline, 0x1234, 65, 100);
        }
        assert_eq!(pipeline.data.af_codes(), vec![65, 65, 100]);
        assert_eq!(
            pipeline.data.af_method_b_pairs()[0]
                .alternative
                .frequency_khz(),
            Some(97_500)
        );
    }

    #[test]
    fn af_entries_expire_after_group_age() {
        let mut pipeline = Pipeline::new(0.0);
        feed_af_pair(&mut pipeline, 0x1234, 95, 100);
        assert_eq!(pipeline.data.af.len(), 2);
        feed_filler_groups(&mut pipeline, AF_EXPIRY_GROUPS);
        assert!(pipeline.data.af.is_empty());
    }

    #[test]
    fn oda_registration_persists_and_expires() {
        let mut pipeline = Pipeline::new(0.0);
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        assert_eq!(pipeline.data.oda_app_for(22), Some(ODA_RT_PLUS));

        // Refreshing within the window keeps the registration alive.
        for _ in 0..3 {
            feed_filler_groups(&mut pipeline, ODA_EXPIRY_GROUPS / 4);
            register_oda(&mut pipeline, 22, ODA_RT_PLUS);
            assert!(pipeline.data.is_oda_group(22));
        }

        // Without a refresh the registration ages out and the built-in
        // group handler is no longer suppressed.
        feed_filler_groups(&mut pipeline, ODA_EXPIRY_GROUPS);
        assert!(!pipeline.data.is_oda_group(22));
        assert!(pipeline.data.oda.is_empty());
    }

    #[test]
    fn oda_zero_application_removes_registration() {
        let mut pipeline = Pipeline::new(0.0);
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        assert!(pipeline.data.is_oda_group(22));
        register_oda(&mut pipeline, 22, 0);
        assert!(!pipeline.data.is_oda_group(22));
        assert!(pipeline.data.oda.is_empty());
    }

    #[test]
    fn rt_plus_payload_decodes_tags() {
        let mut pipeline = Pipeline::new(0.0);
        // 11A (group code 22) carries RT+: toggle and running set, tag 1 is
        // item title 1 at 22/22, tag 2 is item artist 2 at 50/10.
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        let bits = (1u64 << 36)
            | (1u64 << 35)
            | (1u64 << 29)
            | (22u64 << 23)
            | (22u64 << 17)
            | (2u64 << 11)
            | (50u64 << 5)
            | 10;
        let group = [
            (0x1234, Offset::A),
            (block_b(11, 0, false, 0, (bits >> 32) as u16), Offset::B),
            (((bits >> 16) & 0xffff) as u16, Offset::C),
            ((bits & 0xffff) as u16, Offset::D),
        ];
        feed_group(&mut pipeline, &group);

        let rt = pipeline.data.rt_plus.expect("RT+ tags");
        assert!(rt.item_toggle);
        assert!(rt.item_running);
        let title = rt.tags[0].expect("tag 1");
        assert_eq!(title.content_type, 1);
        assert_eq!(title.start, 22);
        assert_eq!(title.length, 22);
        assert_eq!(title.char_count(), 23);
        assert_eq!(title.range(), 22..45);
        let artist = rt.tags[1].expect("tag 2");
        assert_eq!(artist.content_type, 2);
        assert_eq!(artist.start, 50);
        assert_eq!(artist.length, 10);
        assert_eq!(artist.char_count(), 11);

        // A dummy content type is reported as no tag.
        let dummy = OdaPayload {
            block_b: 0,
            block_c: Some(0),
            block_d: Some(0),
            version_b: false,
        };
        let dummy_rt = dummy.rt_plus().expect("complete RT+ payload");
        assert_eq!(dummy_rt.tags, [None, None]);
        assert!(!dummy_rt.item_toggle);
        assert!(!dummy_rt.item_running);
        assert_eq!(OdaPayload::default().rt_plus(), None);
    }

    #[test]
    fn rt_plus_tags_clear_with_registration() {
        let mut pipeline = Pipeline::new(0.0);
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        let bits = (1u64 << 36) | (1u64 << 35) | (1u64 << 29);
        let group = [
            (0x1234, Offset::A),
            (block_b(11, 0, false, 0, (bits >> 32) as u16), Offset::B),
            (((bits >> 16) & 0xffff) as u16, Offset::C),
            ((bits & 0xffff) as u16, Offset::D),
        ];
        feed_group(&mut pipeline, &group);
        assert!(pipeline.data.rt_plus.is_some());

        // Reassigning the group to another application invalidates the tags.
        register_oda(&mut pipeline, 22, 0x1234);
        assert!(pipeline.data.rt_plus.is_none());

        // Deregistering it has the same effect.
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        feed_group(&mut pipeline, &group);
        assert!(pipeline.data.rt_plus.is_some());
        register_oda(&mut pipeline, 22, 0);
        assert!(pipeline.data.rt_plus.is_none());
    }

    /// Build an RT+ ODA group (group type code `group`) from its 37 bits.
    fn rt_plus_group(pi: u16, group: u8, bits: u64) -> Vec<(u16, Offset)> {
        vec![
            (pi, Offset::A),
            (
                block_b(group >> 1, group & 1, false, 0, (bits >> 32) as u16),
                Offset::B,
            ),
            (((bits >> 16) & 0xffff) as u16, Offset::C),
            ((bits & 0xffff) as u16, Offset::D),
        ]
    }

    fn rt_plus_bits(t1: (u8, u8, u8), t2: (u8, u8, u8)) -> u64 {
        (t1.0 as u64) << 29
            | (t1.1 as u64) << 23
            | (t1.2 as u64) << 17
            | (t2.0 as u64) << 11
            | (t2.1 as u64) << 5
            | t2.2 as u64
    }

    #[test]
    fn rt_plus_tag_slices_current_radiotext() {
        let mut pipeline = Pipeline::new(0.0);
        for (segment, text) in [(0, *b"HELL"), (1, *b"O RD"), (2, *b"S WO"), (3, *b"RLD ")] {
            feed_group(&mut pipeline, &group2a(0x1234, false, segment, &text));
        }
        assert_eq!(pipeline.data.rt, "HELLO RDS WORLD");

        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        // Tag 1: item title at 0 with a 4 length marker ("HELLO").
        // Tag 2: item album at 6 with an 8 length marker ("RDS WORLD").
        let bits = rt_plus_bits((1, 0, 4), (2, 6, 8));
        feed_group(&mut pipeline, &rt_plus_group(0x1234, 22, bits));

        let tags = pipeline.data.rt_plus_tags();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].content_type, 1);
        assert_eq!(tags[0].content_type_name, "item.title");
        assert_eq!(tags[0].range, 0..5);
        assert_eq!(tags[0].text.as_deref(), Some("HELLO"));
        assert!(tags[0].is_valid());
        assert_eq!(tags[1].content_type, 2);
        assert_eq!(tags[1].content_type_name, "item.album");
        assert_eq!(tags[1].range, 6..15);
        assert_eq!(tags[1].text.as_deref(), Some("RDS WORLD"));
        assert!(tags[1].is_valid());
        assert_eq!(pipeline.data.rt_plus_tag_text(1).as_deref(), Some("HELLO"));
        assert_eq!(pipeline.data.rt_plus_tag_text(9), None);
    }

    #[test]
    fn rt_plus_tag_out_of_range_is_unavailable() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group2a(0x1234, false, 0, b"TEST"));
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        // Start 60 is far beyond the four-character message.
        let bits = rt_plus_bits((1, 60, 10), (0, 0, 0));
        feed_group(&mut pipeline, &rt_plus_group(0x1234, 22, bits));

        let tags = pipeline.data.rt_plus_tags();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].text, None);
        assert!(!tags[0].is_valid());
        assert_eq!(pipeline.data.rt_plus_tag_text(1), None);

        let tag = RtPlusTag {
            content_type: 1,
            start: 60,
            length: 10,
        };
        assert!(!tag.fits("TEST"));
        assert_eq!(tag.text("TEST"), None);

        // Character positions, not bytes, so an accented text still slices.
        let accented = RtPlusTag {
            content_type: 1,
            start: 1,
            length: 1,
        };
        assert!(accented.fits("áéí"));
        assert_eq!(accented.text("áéí"), Some("éí"));

        assert_eq!(rt_plus_content_type_name(1), "item.title");
        assert_eq!(rt_plus_content_type_name(63), "get_data");
        assert_eq!(rt_plus_content_type_name(64), "unknown");
    }

    #[test]
    fn rt_plus_tags_clear_when_radiotext_message_changes() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group2a(0x1234, false, 0, b"OLD "));
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        feed_group(
            &mut pipeline,
            &rt_plus_group(0x1234, 22, rt_plus_bits((1, 0, 2), (0, 0, 0))),
        );
        assert!(pipeline.data.rt_plus.is_some());

        // The A/B flag starts a new RadioText message, so the old markers no
        // longer describe the current text.
        feed_group(&mut pipeline, &group2a(0x1234, true, 0, b"NEW "));
        assert!(pipeline.data.rt_plus.is_none());
    }

    /// Build a TMC group 8A from its five low block-B bits and blocks C/D.
    fn group8a(pi: u16, b_low: u16, c: u16, d: u16) -> Vec<(u16, Offset)> {
        vec![
            (pi, Offset::A),
            (block_b(8, 0, false, 0, b_low & 0x1f), Offset::B),
            (c, Offset::C),
            (d, Offset::D),
        ]
    }

    #[test]
    fn tmc_single_group_decodes_basic_fields() {
        let mut pipeline = Pipeline::new(0.0);
        // T = 0, F = 1 (single group), DP = 1 (15 minutes).  Block C has the
        // diversion bit, negative direction, extent 2 and event 0x123.
        let b_low = 0x09;
        let c = 0xd123;
        let d = 0xc350;
        feed_group(&mut pipeline, &group8a(0x1234, b_low, c, d));

        let tmc = pipeline.data.tmc.expect("TMC message");
        assert!(tmc.single_group);
        assert!(!tmc.tuning_information);
        assert!(!tmc.is_multi_group());
        assert_eq!(tmc.duration_persistence, 1);
        assert_eq!(tmc.continuity_index(), 1);
        assert_eq!(tmc.duration_name(), "15 minutes");
        assert_eq!(tmc.duration_minutes(), Some(15));
        assert!(tmc.diversion);
        assert_eq!(tmc.direction, TmcDirection::Negative);
        assert!(tmc.direction.is_negative());
        assert_eq!(tmc.extent, 2);
        assert_eq!(tmc.event, 0x123);
        assert_eq!(tmc.location, 0xc350);
        assert_eq!(tmc.raw, (0x09u64 << 32) | (0xd123u64 << 16) | 0xc350);
        assert!(pipeline.data.tmc_fields.is_empty());

        // No duration and a positive direction.
        feed_group(&mut pipeline, &group8a(0x1234, 0x08, 0x0021, 7));
        let tmc = pipeline.data.tmc.expect("TMC message");
        assert_eq!(tmc.duration_minutes(), None);
        assert_eq!(tmc.direction, TmcDirection::Positive);
        assert!(!tmc.diversion);
        assert_eq!(tmc.duration_name(), "no duration given");
    }

    #[test]
    fn tmc_tuning_group_is_not_a_user_message() {
        let mut pipeline = Pipeline::new(0.0);
        // T = 1: tuning information.  No user message should be produced.
        feed_group(&mut pipeline, &group8a(0x1234, 0x18, 0, 0x4321));
        assert!(pipeline.data.tmc.is_none());
    }

    #[test]
    fn tmc_multi_group_frames_optional_content() {
        let mut pipeline = Pipeline::new(0.0);
        // First group: F = 0 (multi), continuity index 2, first-group flag
        // set, positive direction, extent 1, event 0x100, location 1000.
        let start_c = 0x8000 | (1 << 11) | 0x0100;
        feed_group(&mut pipeline, &group8a(0x1234, 0x02, start_c, 1000));
        let tmc = pipeline.data.tmc.expect("TMC start group");
        assert!(tmc.is_multi_group());
        assert_eq!(tmc.continuity_index(), 2);
        assert_eq!(tmc.event, 0x100);
        assert_eq!(tmc.location, 1000);
        assert_eq!(tmc.extent, 1);
        assert!(pipeline.data.tmc_fields.is_empty());

        // Optional content: label 2 (length of route affected, 5 bits) = 3,
        // then label 7 (explicit start time, 8 bits) = 100, zero padded to
        // the 28-bit free-format chunk.
        let mut bits = Vec::new();
        for (value, len) in [(2u32, 4u32), (3, 5), (7, 4), (100, 8)] {
            for i in (0..len).rev() {
                bits.push((value >> i) & 1 != 0);
            }
        }
        while bits.len() < 28 {
            bits.push(false);
        }
        let word = bits.iter().fold(0u32, |acc, &bit| (acc << 1) | bit as u32);
        // First continuation group: second-group flag, GSI 1.
        let cont_c = 0x4000 | (1 << 12) | ((word >> 16) as u16 & 0x0fff);
        let cont_d = (word & 0xffff) as u16;
        feed_group(&mut pipeline, &group8a(0x1234, 0x02, cont_c, cont_d));
        // GSI 1 is not the last group, so nothing is published yet.
        assert!(pipeline.data.tmc_fields.is_empty());

        // Last group: GSI 0, all-zero free format terminates the field list.
        feed_group(&mut pipeline, &group8a(0x1234, 0x02, 0, 0));
        assert_eq!(
            pipeline.data.tmc_fields,
            vec![
                TmcField {
                    label: 2,
                    name: "Length of route affected",
                    value: 3,
                },
                TmcField {
                    label: 7,
                    name: "Explicit start time",
                    value: 100,
                },
            ]
        );
    }

    #[test]
    fn tmc_oda_registration_routes_group_8a() {
        let mut pipeline = Pipeline::new(0.0);
        register_oda(&mut pipeline, GROUP_8A, ODA_TMC);
        assert_eq!(pipeline.data.tmc_app(), Some(ODA_TMC));
        feed_group(&mut pipeline, &group8a(0x1234, 0x08, 0x0001, 42));
        assert_eq!(pipeline.data.tmc.expect("TMC message").location, 42);

        // A different ODA on 8A suppresses the built-in TMC handler.
        let mut pipeline = Pipeline::new(0.0);
        register_oda(&mut pipeline, GROUP_8A, 0x1234);
        feed_group(&mut pipeline, &group8a(0x1234, 0x08, 0x0001, 42));
        assert!(pipeline.data.tmc.is_none());
    }

    #[test]
    fn tmc_state_clears_on_station_change() {
        let mut pipeline = Pipeline::new(0.0);
        feed_group(&mut pipeline, &group8a(0x1234, 0x08, 0x0001, 42));
        register_tmc_system(&mut pipeline, 1 << 6);
        assert!(pipeline.data.tmc.is_some());
        assert!(pipeline.data.tmc_system.is_some());
        feed_group(&mut pipeline, &group0(0x4321, 0, b"AB", None, false));
        assert!(pipeline.data.tmc.is_none());
        assert!(pipeline.data.tmc_fields.is_empty());
        assert!(pipeline.data.tmc_system.is_none());
    }

    #[test]
    fn tmc_system_clears_when_group_reassigned() {
        let mut pipeline = Pipeline::new(0.0);
        register_tmc_system(&mut pipeline, 1 << 6);
        assert!(pipeline.data.tmc_system.is_some());
        register_oda(&mut pipeline, GROUP_8A, 0x1234);
        assert!(pipeline.data.tmc_system.is_none());
    }

    #[test]
    fn af_entries_expire_with_injected_wall_clock() {
        let mut pipeline = Pipeline::new(0.0);
        pipeline.set_now_ms(Some(1_000));
        feed_af_pair(&mut pipeline, 0x1234, 95, 100);
        assert_eq!(pipeline.data.af.len(), 2);

        // Just inside the wall-clock window the entries survive even though
        // only one group has passed.
        pipeline.set_now_ms(Some(1_000 + AF_EXPIRY_MS - 1));
        feed_filler_groups(&mut pipeline, 1);
        assert_eq!(pipeline.data.af.len(), 2);

        // Past the window they expire by time, without AF_EXPIRY_GROUPS.
        pipeline.set_now_ms(Some(1_000 + AF_EXPIRY_MS + 1));
        feed_filler_groups(&mut pipeline, 1);
        assert!(pipeline.data.af.is_empty());
    }

    #[test]
    fn oda_registration_expires_with_injected_wall_clock() {
        let mut pipeline = Pipeline::new(0.0);
        pipeline.set_now_ms(Some(1_000));
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        assert!(pipeline.data.is_oda_group(22));

        pipeline.set_now_ms(Some(1_000 + ODA_EXPIRY_MS - 1));
        feed_filler_groups(&mut pipeline, 1);
        assert!(pipeline.data.is_oda_group(22));

        pipeline.set_now_ms(Some(1_000 + ODA_EXPIRY_MS + 1));
        feed_filler_groups(&mut pipeline, 1);
        assert!(!pipeline.data.is_oda_group(22));
    }

    #[test]
    fn decoder_clock_source_drives_expiry() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let clock = Arc::new(AtomicU64::new(1_000));
        let source = clock.clone();
        let mut decoder = RdsDecoder::new(1_200_000.0);
        decoder.set_time_source(move || source.load(Ordering::Relaxed));
        assert_eq!(decoder.wall_clock_ms(), Some(1_000));

        feed_af_pair(&mut decoder.pipelines[0], 0x1234, 95, 100);
        assert_eq!(decoder.pipelines[0].data.af.len(), 2);

        clock.store(1_000 + AF_EXPIRY_MS + 1, Ordering::Relaxed);
        decoder.poll_clock();
        assert_eq!(decoder.wall_clock_ms(), Some(1_000 + AF_EXPIRY_MS + 1));
        feed_filler_groups(&mut decoder.pipelines[0], 1);
        assert!(decoder.pipelines[0].data.af.is_empty());

        decoder.clear_time_source();
        assert_eq!(decoder.wall_clock_ms(), None);
        assert_eq!(decoder.pipelines[0].now_ms, None);
    }

    #[test]
    fn wall_clock_survives_decoder_reset() {
        let mut decoder = RdsDecoder::new(1_200_000.0);
        decoder.set_wall_clock_ms(Some(5_000));
        decoder.reset();
        assert_eq!(decoder.wall_clock_ms(), Some(5_000));
        assert_eq!(decoder.pipelines[0].now_ms, Some(5_000));
    }

    #[test]
    fn tmc_event_subset_lookup() {
        assert!(TMC_EVENTS
            .windows(2)
            .all(|pair| pair[0].code < pair[1].code));
        let info = tmc_event(101).expect("stationary traffic");
        assert_eq!(info.description, "stationary traffic");
        assert_eq!(info.nature, TmcEventNature::Information);
        assert_eq!(info.urgency, TmcUrgency::Urgent);
        assert_eq!(info.quantifier, TmcQuantifier::SmallNumber);
        assert_eq!(info.update_class, 1);
        assert_eq!(info.update_class_name(), Some("Level of service"));

        let accident = tmc_event(202).expect("serious accident");
        assert_eq!(accident.update_class_name(), Some("Accidents"));
        assert_eq!(accident.urgency.name(), "urgent");

        let delay = tmc_event(1601).expect("delays");
        assert_eq!(delay.description, "delays (Q)");
        assert_eq!(delay.quantifier, TmcQuantifier::UpToMinutes);
        assert_eq!(delay.update_class_name(), Some("Delays"));

        let null = tmc_event(TMC_EVENT_NULL).expect("null message");
        assert_eq!(null.nature, TmcEventNature::Silent);
        assert_eq!(null.update_class_name(), Some("Special messages"));

        assert!(tmc_event(0).is_none());
        assert!(tmc_event(3).is_none());
        assert!(tmc_event(2048).is_none());
        assert_eq!(tmc_update_class_name(3), Some("Accidents"));
        assert_eq!(tmc_update_class_name(31), Some("Special messages"));
        assert_eq!(tmc_update_class_name(32), None);
        assert_eq!(tmc_update_class_name(0), None);

        let message = TmcMessage {
            event: 101,
            single_group: true,
            ..TmcMessage::default()
        };
        assert_eq!(message.event_description(), Some("stationary traffic"));
        assert_eq!(message.update_class(), Some(1));
        assert_eq!(message.urgency(), Some(TmcUrgency::Urgent));
        assert_eq!(message.urgency_name(), Some("urgent"));
        assert_eq!(message.nature(), Some(TmcEventNature::Information));
        assert_eq!(message.nature_name(), Some("information"));
        assert!(!message.is_null_event());
    }

    #[test]
    fn tmc_optional_content_values_decode() {
        let duration = TmcField {
            label: 0,
            name: "Duration",
            value: 3,
        };
        assert!(duration.is_duration());
        assert_eq!(duration.duration_name(), Some("1 hour"));
        assert_eq!(duration.duration_minutes(), Some(60));
        assert_eq!(duration.value_text().as_deref(), Some("1 hour"));

        let control = TmcField {
            label: 1,
            name: "Control code",
            value: 5,
        };
        assert_eq!(control.value_text().as_deref(), Some("diversion advice"));

        let length = TmcField {
            label: 2,
            name: "Length of route affected",
            value: 5,
        };
        assert_eq!(length.route_length_km(), Some(5));
        assert_eq!(length.value_text().as_deref(), Some("5 km"));
        let longer = TmcField {
            label: 2,
            name: "Length of route affected",
            value: 20,
        };
        assert_eq!(longer.route_length_km(), Some(45));

        let speed = TmcField {
            label: 3,
            name: "Speed limit advice",
            value: 10,
        };
        assert_eq!(speed.speed_limit_kmh(), Some(50));
        assert_eq!(speed.value_text().as_deref(), Some("50 km/h"));

        let supplementary = TmcField {
            label: 6,
            name: "Supplementary information code",
            value: 12,
        };
        assert_eq!(
            supplementary.value_text().as_deref(),
            Some("drive carefully")
        );

        let additional_event = TmcField {
            label: 9,
            name: "Additional event",
            value: 101,
        };
        assert_eq!(
            additional_event.value_text().as_deref(),
            Some("stationary traffic")
        );

        let destination = TmcField {
            label: 0x0b,
            name: "Destination",
            value: TMC_LOCATION_EVERYBODY as u32,
        };
        assert_eq!(destination.value_text().as_deref(), Some("everybody"));

        let separator = TmcField {
            label: 0x0e,
            name: "Separator",
            value: 0,
        };
        assert!(separator.is_separator());
        assert_eq!(separator.value_text(), None);

        let quantifier = TmcField {
            label: 4,
            name: "Quantifier",
            value: 3,
        };
        assert_eq!(quantifier.value_text(), None);
        assert_eq!(tmc_control_code_name(7), Some("extent + 16"));
        assert_eq!(
            tmc_supplementary_info(1),
            Some("heavy lorries are recommended to avoid the area")
        );
        assert_eq!(tmc_supplementary_info(200), None);
    }

    fn register_tmc_system(pipeline: &mut Pipeline, message: u16) {
        register_oda_with_message(pipeline, GROUP_8A, ODA_TMC, message);
    }

    #[test]
    fn tmc_system_information_decodes_variants() {
        let mut pipeline = Pipeline::new(0.0);
        // Variant 0: LTN 1, AFI set, mode clear, scope international + urban.
        register_tmc_system(&mut pipeline, (1 << 6) | (1 << 5) | 0b1001);
        let info = pipeline.data.tmc_system_info().expect("system info");
        assert_eq!(info.location_table, Some(1));
        assert_eq!(info.encrypted, Some(false));
        assert!(!info.is_encrypted());
        assert!(info.afi);
        assert!(!info.mode);
        assert!(info.scope.international);
        assert!(info.scope.urban);
        assert!(!info.scope.national);
        assert_eq!(info.scope.names(), vec!["international", "urban"]);
        assert_eq!(pipeline.data.tmc_location_table(), Some(1));

        // Variant 1: gap 2 (8 s), SID 7, LTCC 0xD.
        register_tmc_system(&mut pipeline, (1 << 14) | (2 << 12) | (7 << 6) | 0x0d);
        // Variant 2: LTECC 0xE0.
        register_tmc_system(&mut pipeline, (2 << 14) | 0xe0);
        let info = pipeline.data.tmc_system_info().expect("system info");
        assert_eq!(info.gap, Some(2));
        assert_eq!(info.gap_seconds(), Some(8));
        assert_eq!(info.service_id, Some(7));
        assert_eq!(info.ltcc, Some(0x0d));
        assert_eq!(info.ltecc, Some(0xe0));
        assert_eq!(info.country_code(0, None), Some("de"));
        assert_eq!(pipeline.data.tmc_country_code(), Some("de"));
        assert_eq!(pipeline.data.tmc_location_table(), Some(1));
    }

    #[test]
    fn tmc_encryption_flags_and_ltn() {
        let mut pipeline = Pipeline::new(0.0);
        // Variant 0 with LTN 0 announces encrypted location codes.
        register_tmc_system(&mut pipeline, 0);
        let info = pipeline.data.tmc_system_info().expect("system info");
        assert_eq!(info.encrypted, Some(true));
        assert!(info.is_encrypted());
        assert_eq!(info.location_table, None);
        assert_eq!(pipeline.data.tmc_location_table(), None);

        // An encrypted user message still decodes the clear event fields.
        feed_group(&mut pipeline, &group8a(0x1234, 0x08, 0x0065, 0x1234));
        let tmc = pipeline.data.tmc.expect("TMC message");
        assert_eq!(tmc.event, 101);
        assert_eq!(tmc.event_description(), Some("stationary traffic"));
        assert!(tmc.location_encrypted);
        assert_eq!(tmc.location, 0x1234);

        // Encryption administration group: static test, SID 7, ENCID 31,
        // LTNBE 1.  It must not replace the user message.
        let eag = group8a(0x1234, 0, (1 << 11) | (7 << 5) | 31, 1 << 10);
        feed_group(&mut pipeline, &eag);
        let info = pipeline.data.tmc_system_info().expect("system info");
        assert!(info.is_encrypted());
        assert_eq!(info.service_id, Some(7));
        assert_eq!(info.encryption_id, Some(31));
        assert_eq!(info.location_table_before_encryption, Some(1));
        assert_eq!(info.test_mode, Some(TmcTestMode::Static));
        assert_eq!(pipeline.data.tmc_location_table(), Some(1));
        assert_eq!(pipeline.data.tmc.expect("user message").event, 101);
        assert!(pipeline.tmc_pending.is_none());
    }

    #[test]
    fn tmc_tuning_info_and_other_networks() {
        let mut pipeline = Pipeline::new(0.0);
        // Variant 4 carries SPN characters 1-4, variant 5 characters 5-8.
        feed_group(&mut pipeline, &group8a(0x1234, 0x14, 0x5445, 0x5354));
        feed_group(&mut pipeline, &group8a(0x1234, 0x15, 0x544d, 0x4320));
        let info = pipeline.data.tmc_system_info().expect("system info");
        assert_eq!(info.service_provider_name, "TESTTMC");

        // Variant 9: another network with LTN 2, national + urban scope,
        // SID 7 and PI 0x4321.
        feed_group(
            &mut pipeline,
            &group8a(0x1234, 0x19, (2 << 10) | (0b0101 << 6) | 7, 0x4321),
        );
        let info = pipeline.data.tmc_system_info().expect("system info");
        let network = info
            .other_networks
            .iter()
            .find(|network| network.pi == 0x4321)
            .expect("other network");
        assert_eq!(network.location_table, Some(2));
        assert_eq!(network.service_id, Some(7));
        let scope = network.scope.expect("scope");
        assert!(scope.national);
        assert!(scope.urban);
        assert!(!scope.international);

        // Variant 6: two alternative frequencies for the same network.
        feed_group(
            &mut pipeline,
            &group8a(0x1234, 0x16, (95 << 8) | 100, 0x4321),
        );
        // Variant 7: tuning and mapped frequency.
        feed_group(
            &mut pipeline,
            &group8a(0x1234, 0x17, (95 << 8) | 100, 0x4321),
        );
        let info = pipeline.data.tmc_system_info().expect("system info");
        let network = info
            .other_networks
            .iter()
            .find(|network| network.pi == 0x4321)
            .expect("other network");
        assert_eq!(network.frequencies, vec![95, 100]);
        assert_eq!(network.frequencies_mhz(), vec![97.0, 97.5]);
        assert_eq!(network.tuning_frequency, Some(95));
        assert_eq!(network.mapped_frequency, Some(100));

        // A tuning group is not a user message.
        assert!(pipeline.data.tmc.is_none());
        // Variant 8 advertises one or two further PI codes.
        feed_group(&mut pipeline, &group8a(0x1234, 0x18, 0x4321, 0x4322));
        let info = pipeline.data.tmc_system_info().expect("system info");
        assert!(info.other_networks.iter().any(|n| n.pi == 0x4322));
    }

    #[test]
    fn tmc_location_codes_and_country_table() {
        assert_eq!(tmc_location_kind(0), TmcLocationKind::NoLocation);
        assert_eq!(tmc_location_kind(1), TmcLocationKind::Point);
        assert_eq!(tmc_location_kind(63_487), TmcLocationKind::Point);
        assert_eq!(tmc_location_kind(63_488), TmcLocationKind::Reserved);
        assert_eq!(
            tmc_location_kind(TMC_LOCATION_EVERYBODY),
            TmcLocationKind::Everybody
        );
        assert_eq!(
            tmc_location_kind(TMC_LOCATION_SILENT),
            TmcLocationKind::Silent
        );
        assert_eq!(
            tmc_location_kind(TMC_LOCATION_NONE),
            TmcLocationKind::NoLocation
        );

        let foreign = TMC_LOCATION_FOREIGN_MASK | (13 << 6) | 2;
        assert_eq!(
            tmc_location_kind(foreign),
            TmcLocationKind::ForeignTable {
                country: 13,
                location_table: 2
            }
        );
        assert_eq!(tmc_location_kind(foreign).foreign_table(), Some((13, 2)));
        assert!(tmc_location_kind(1).is_point());

        let message = TmcMessage {
            location: foreign,
            ..TmcMessage::default()
        };
        assert_eq!(message.location_country(Some(0xe0)), Some("de"));
        assert_eq!(message.location_country(None), None);

        assert_eq!(rds_country_code(13, 0xe0), Some("de"));
        assert_eq!(rds_country_code(1, 0xe1), Some("gr"));
        assert_eq!(rds_country_code(15, 0xe1), Some("fr"));
        assert_eq!(rds_country_code(1, 0xf2), Some("kw"));
        assert_eq!(rds_country_code(0, 0xe0), None);
        assert_eq!(rds_country_code(13, 0x00), None);
    }

    #[test]
    fn rt_plus_version_b_group_keeps_last_valid_tags() {
        let mut pipeline = Pipeline::new(0.0);
        register_oda(&mut pipeline, 22, ODA_RT_PLUS);
        register_oda(&mut pipeline, 23, ODA_RT_PLUS);

        let bits = rt_plus_bits((1, 0, 4), (2, 6, 8));
        feed_group(&mut pipeline, &rt_plus_group(0x1234, 22, bits));
        assert!(pipeline.data.rt_plus.is_some());

        // RT+ is version-A only.  A version-B group in an RT+-assigned group
        // carries the PI in block C and must not clear the valid tags.
        let version_b = vec![
            (0x1234, Offset::A),
            (block_b(11, 1, false, 0, 0), Offset::B),
            (0x1234, Offset::CPrime),
            (0xbeef, Offset::D),
        ];
        feed_group(&mut pipeline, &version_b);
        assert!(pipeline.data.rt_plus.is_some());
        let payload = pipeline.data.oda_payload(23).expect("ODA payload");
        assert!(payload.version_b);
        assert_eq!(payload.rt_plus(), None);
        assert_eq!(
            pipeline.data.rt_plus.expect("tags").tags[0],
            Some(RtPlusTag {
                content_type: 1,
                start: 0,
                length: 4
            })
        );

        // The 3A message bits expose the RT+ control fields.
        register_oda_with_message(&mut pipeline, 22, ODA_RT_PLUS, 0x2f05);
        let registration = pipeline
            .data
            .rt_plus_registration()
            .expect("RT+ registration");
        assert!(registration.ert);
        assert!(!registration.cb);
        assert_eq!(registration.server_control_bits, 0x0f);
        assert_eq!(registration.template_number, 5);
    }
}
