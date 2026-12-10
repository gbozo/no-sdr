//! INI configuration handling compatible with ka9q-radio's use of iniparser.
//!
//! The original program uses iniparser and combines `section:key` names.
//! This module provides the same semantics: case-insensitive section and key
//! lookup, `;`/`#` comments, quoted strings, and the numeric suffixes used by
//! the shipped configuration files (`k`, `m`, `g`, plus frequency strings such
//! as `14m074000`).

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Maximum number of files read from a `radiod@name.conf.d` directory
/// (C `N_SUBFILES`).  Extra files are ignored, as in radio.c.
pub const N_SUBFILES: usize = 100;

/// One section's key/value pairs, preserving insertion order.
#[derive(Debug, Clone, Default)]
pub struct Section {
    pub name: String,
    entries: Vec<(String, String)>,
    index: HashMap<String, usize>,
}

impl Section {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            entries: Vec::new(),
            index: HashMap::new(),
        }
    }

    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let lower = key.to_ascii_lowercase();
        let value = value.into();
        if let Some(&i) = self.index.get(&lower) {
            self.entries[i].1 = value;
        } else {
            self.index.insert(lower, self.entries.len());
            self.entries.push((key, value));
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        let lower = key.to_ascii_lowercase();
        self.index.get(&lower).map(|&i| self.entries[i].1.as_str())
    }

    pub fn get_int(&self, key: &str, default: i64) -> i64 {
        self.get(key).and_then(|s| parse_i64(s)).unwrap_or(default)
    }

    pub fn get_unsigned(&self, key: &str, default: u64) -> u64 {
        self.get_int(key, default as i64).unsigned_abs()
    }

    pub fn get_float(&self, key: &str, default: f32) -> f32 {
        self.get(key)
            .and_then(|s| parse_number(s))
            .map(|v| v as f32)
            .unwrap_or(default)
    }

    pub fn get_double(&self, key: &str, default: f64) -> f64 {
        self.get(key)
            .and_then(|s| parse_number(s))
            .unwrap_or(default)
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        // iniparser returns the caller's default when a value is present but
        // not recognisable, rather than silently treating it as false.
        self.get(key).and_then(parse_bool_opt).unwrap_or(default)
    }

    pub fn get_string<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).unwrap_or(default)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.index.contains_key(&key.to_ascii_lowercase())
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(k, _)| k.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A parsed INI file.  Sections are stored case-insensitively and in order.
#[derive(Debug, Clone, Default)]
pub struct Dictionary {
    sections: Vec<Section>,
    index: HashMap<String, usize>,
    pub source: Option<PathBuf>,
}

impl Dictionary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut d = Self::new();
        d.parse_into(text)?;
        Ok(d)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| {
            Error::config(format!("cannot read config file {}: {e}", path.display()))
        })?;
        let mut d = Self::parse(&text)?;
        d.source = Some(path.to_path_buf());
        Ok(d)
    }

    /// Load a file and every `*.conf` file in a sibling `.d` directory,
    /// mirroring radiod's `radiod@name.conf.d/` convention.
    pub fn load_with_dropins(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if path.is_dir() {
            return Self::load_conf_dir(path);
        }
        // radio.c only consults `<file>.d` when the primary file does not
        // exist as a regular file.
        if path.is_file() {
            return Self::load(path);
        }
        let dropin = PathBuf::from(format!("{}.d", path.display()));
        if dropin.is_dir() {
            return Self::load_conf_dir(&dropin);
        }
        Self::load(path)
    }

    /// Merge the regular `*.conf` files in a directory in name order.
    ///
    /// radio.c sorts the directory entries before concatenating them, skips
    /// anything that is not a regular `.conf` file, stops after
    /// [`N_SUBFILES`](crate::config::N_SUBFILES) files and treats an empty
    /// directory as a fatal configuration error.
    fn load_conf_dir(dir: &Path) -> Result<Self> {
        let mut files: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "conf"))
            .collect();
        files.sort();
        if files.is_empty() {
            return Err(Error::config(format!(
                "{}: empty config directory",
                dir.display()
            )));
        }
        files.truncate(N_SUBFILES);
        let mut d = Self::default();
        for f in files {
            d.merge(Self::load(&f)?);
        }
        Ok(d)
    }

    pub fn merge(&mut self, other: Dictionary) {
        for sec in other.sections {
            for (k, v) in sec.entries {
                self.set(&sec.name, &k, &v);
            }
        }
    }

    pub fn parse_into(&mut self, text: &str) -> Result<()> {
        let mut current = String::from("global");
        self.ensure_section(&current);
        let mut pending: Option<String> = None;

        for (lineno, raw) in text.lines().enumerate() {
            let mut line = strip_comment(raw);
            if line.trim().is_empty() {
                continue;
            }
            // Backslash continuation, as used by the shipped band lists.
            if line.trim_end().ends_with('\\') {
                let s = line.trim_end().trim_end_matches('\\').to_string();
                pending = Some(match pending {
                    Some(p) => format!("{p} {s}"),
                    None => s,
                });
                continue;
            }
            if let Some(p) = pending.take() {
                line = format!("{p} {line}");
            }
            let line = line.trim();
            if line.starts_with('[') {
                let end = line.find(']').ok_or_else(|| {
                    Error::config(format!("line {}: unterminated section header", lineno + 1))
                })?;
                current = line[1..end].trim().to_string();
                if current.is_empty() {
                    return Err(Error::config(format!(
                        "line {}: empty section name",
                        lineno + 1
                    )));
                }
                self.ensure_section(&current);
                continue;
            }
            let eq = [line.find('='), line.find(':')]
                .into_iter()
                .flatten()
                .min()
                .ok_or_else(|| Error::config(format!("line {}: expected key=value", lineno + 1)))?;
            let key = line[..eq].trim();
            if key.is_empty() {
                return Err(Error::config(format!("line {}: empty key", lineno + 1)));
            }
            let value = unquote(line[eq + 1..].trim());
            self.set(&current, key, &value);
        }
        Ok(())
    }

    fn ensure_section(&mut self, name: &str) -> usize {
        let lower = name.to_ascii_lowercase();
        if let Some(&i) = self.index.get(&lower) {
            return i;
        }
        self.index.insert(lower, self.sections.len());
        self.sections.push(Section::new(name));
        self.sections.len() - 1
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.index
            .get(&name.to_ascii_lowercase())
            .map(|&i| &self.sections[i])
    }

    pub fn section_mut(&mut self, name: &str) -> Option<&mut Section> {
        match self.index.get(&name.to_ascii_lowercase()) {
            Some(&i) => Some(&mut self.sections[i]),
            None => None,
        }
    }

    pub fn sections(&self) -> impl Iterator<Item = &Section> {
        self.sections.iter()
    }

    pub fn section_names(&self) -> impl Iterator<Item = &str> {
        self.sections.iter().map(|s| s.name.as_str())
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.section(section).and_then(|s| s.get(key))
    }

    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let i = self.ensure_section(section);
        self.sections[i].insert(key, value);
    }

    pub fn get_int(&self, section: &str, key: &str, default: i64) -> i64 {
        self.section(section)
            .map(|s| s.get_int(key, default))
            .unwrap_or(default)
    }

    pub fn get_unsigned(&self, section: &str, key: &str, default: u64) -> u64 {
        self.section(section)
            .map(|s| s.get_unsigned(key, default))
            .unwrap_or(default)
    }

    pub fn get_float(&self, section: &str, key: &str, default: f32) -> f32 {
        self.section(section)
            .map(|s| s.get_float(key, default))
            .unwrap_or(default)
    }

    pub fn get_double(&self, section: &str, key: &str, default: f64) -> f64 {
        self.section(section)
            .map(|s| s.get_double(key, default))
            .unwrap_or(default)
    }

    pub fn get_bool(&self, section: &str, key: &str, default: bool) -> bool {
        self.section(section)
            .map(|s| s.get_bool(key, default))
            .unwrap_or(default)
    }

    pub fn get_string<'a>(&'a self, section: &str, key: &str, default: &'a str) -> &'a str {
        self.section(section)
            .and_then(|s| s.get(key))
            .unwrap_or(default)
    }

    /// First value found: preferred section then fallback section.
    pub fn get2_string<'a>(
        &'a self,
        sec1: &str,
        sec2: &str,
        key: &str,
        default: &'a str,
    ) -> &'a str {
        self.get(sec2, key)
            .or_else(|| self.get(sec1, key))
            .unwrap_or(default)
    }

    pub fn get2_int(&self, sec1: &str, sec2: &str, key: &str, default: i64) -> i64 {
        self.get_int(sec2, key, self.get_int(sec1, key, default))
    }

    pub fn get2_bool(&self, sec1: &str, sec2: &str, key: &str, default: bool) -> bool {
        self.get_bool(sec2, key, self.get_bool(sec1, key, default))
    }

    pub fn get2_float(&self, sec1: &str, sec2: &str, key: &str, default: f32) -> f32 {
        self.get_float(sec2, key, self.get_float(sec1, key, default))
    }

    pub fn get2_double(&self, sec1: &str, sec2: &str, key: &str, default: f64) -> f64 {
        self.get_double(sec2, key, self.get_double(sec1, key, default))
    }

    /// List keys in `section` that are not in the supplied whitelist.
    ///
    /// This mirrors `config_validate_section()` in config.c: an unknown key is
    /// a *warning* (the C program prints it and keeps going), and a close
    /// match within an edit distance of two is offered as a suggestion.
    pub fn unknown_keys(&self, section: &str, valid: &[&str]) -> Vec<UnknownKey> {
        let Some(sec) = self.section(section) else {
            return Vec::new();
        };
        let mut bad = Vec::new();
        for key in sec.keys() {
            let lower = key.to_ascii_lowercase();
            if !valid.iter().any(|v| v.eq_ignore_ascii_case(&lower)) {
                bad.push(UnknownKey {
                    section: sec.name.clone(),
                    key: key.to_string(),
                    suggestion: nearest(&lower, valid).map(str::to_string),
                });
            }
        }
        bad
    }

    /// Warn (to stderr) about keys that are not in the supplied whitelist.
    /// Returns the number of unknown keys.
    pub fn validate_section(&self, section: &str, valid: &[&str]) -> usize {
        let bad = self.unknown_keys(section, valid);
        for issue in &bad {
            eprintln!("{issue}");
        }
        bad.len()
    }
}

/// One unrecognised configuration key, as reported by
/// [`Dictionary::unknown_keys`].
///
/// These are warnings, never fatal: the C `config_validate_section()` returns
/// a count and radiod continues running with the offending key ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownKey {
    /// Section name as written in the file.
    pub section: String,
    /// Key name as written in the file.
    pub key: String,
    /// Closest valid key within an edit distance of two, if any.
    pub suggestion: Option<String>,
}

impl fmt::Display for UnknownKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.suggestion {
            // Same wording as config.c's config_validate_section().
            Some(s) => write!(
                f,
                "[{}] key \"{}\": did you mean \"{}\"?",
                self.section, self.key, s
            ),
            None => write!(f, "[{}] key \"{}\" not found", self.section, self.key),
        }
    }
}

fn strip_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_quote = false;
    let mut quote = ' ';
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quote {
            out.push(ch);
            escaped = true;
            continue;
        }
        if in_quote {
            if ch == quote {
                in_quote = false;
            }
            out.push(ch);
            continue;
        }
        match ch {
            '"' | '\'' => {
                in_quote = true;
                quote = ch;
                out.push(ch);
            }
            ';' | '#' => break,
            _ => out.push(ch),
        }
    }
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 {
        let b = s.as_bytes();
        if (b[0] == b'"' && b[s.len() - 1] == b'"') || (b[0] == b'\'' && b[s.len() - 1] == b'\'') {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// Parse a boolean the way iniparser does, returning `None` for an
/// unrecognised value so the caller can keep its previous/default setting.
///
/// iniparser only inspects the first character (`y/Y/1/t/T` → true,
/// `n/N/0/f/F` → false) and returns the supplied default otherwise.  The
/// explicit words `on`/`off` and `enable*`/`disable*` are accepted as a
/// compatible extension because they occur in hand-written configs.
pub fn parse_bool_opt(s: &str) -> Option<bool> {
    let s = s.trim();
    let first = s.chars().next()?;
    match first {
        'y' | 'Y' | '1' | 't' | 'T' => Some(true),
        'n' | 'N' | '0' | 'f' | 'F' => Some(false),
        _ => match s.to_ascii_lowercase().as_str() {
            "on" | "enable" | "enabled" => Some(true),
            "off" | "disable" | "disabled" => Some(false),
            _ => None,
        },
    }
}

/// Parse a boolean, treating an unrecognised value as false.
///
/// Prefer [`parse_bool_opt`] where an existing setting should be preserved.
pub fn parse_bool(s: &str) -> bool {
    parse_bool_opt(s).unwrap_or(false)
}

/// Parse an integer with optional `k`/`m`/`g` SI suffix.
pub fn parse_i64(s: &str) -> Option<i64> {
    parse_number(s).map(|v| v.round() as i64)
}

/// Parse a number with an SI or frequency-style suffix.
///
/// Accepted forms:
/// * ordinary decimal / scientific (`1.5e3`, `-2.4`)
/// * SI multipliers (`912k`, `2.4m`, `1g`)
/// * frequency notation without a decimal point (`14m074000` = 14.074 MHz,
///   `144m488500` = 144.4885 MHz)
pub fn parse_number(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    // parse_frequency() ignores ',' entirely (it only marks that a radix was
    // seen), so thousands separators such as "14,074,000" are accepted.
    let s = if s.contains(',') {
        std::borrow::Cow::Owned(s.replace(',', ""))
    } else {
        std::borrow::Cow::Borrowed(s)
    };
    let lower = s.to_ascii_lowercase();
    // SI / frequency multiplier, possibly used as an embedded decimal point
    // ("14m074000" = 14.074 MHz).
    if let Some(pos) = lower.find(['k', 'm', 'g']) {
        let mult = match lower.as_bytes()[pos] {
            b'k' => 1e3,
            b'm' => 1e6,
            b'g' => 1e9,
            _ => unreachable!(),
        };
        let mut num = lower[..pos].to_string();
        let frac = &lower[pos + 1..];
        if !frac.is_empty() {
            if !frac.starts_with('.') && !num.is_empty() {
                num.push('.');
            }
            num.push_str(frac);
        }
        return num.parse::<f64>().ok().map(|v| v * mult);
    }
    s.parse::<f64>().ok()
}

/// Parse a frequency like C `parse_frequency(s, heuristics)`.  A bare number
/// below 500 is treated as MHz and below 100000 as kHz; a decimal point, comma
/// or SI suffix disables the heuristic.
pub fn parse_frequency(s: &str, heuristics: bool) -> Option<f64> {
    let v = parse_number(s)?;
    if !heuristics {
        return Some(v);
    }
    let t = s.trim().to_ascii_lowercase();
    let explicit =
        t.contains('.') || t.contains(',') || t.contains('k') || t.contains('m') || t.contains('g');
    if explicit {
        Some(v)
    } else if v < 500.0 {
        Some(v * 1e6)
    } else if v < 100_000.0 {
        Some(v * 1e3)
    } else {
        Some(v)
    }
}

fn nearest<'a>(input: &str, choices: &'a [&str]) -> Option<&'a str> {
    let mut best: Option<(&str, usize)> = None;
    for &c in choices {
        if c.eq_ignore_ascii_case(input) {
            return Some(c);
        }
        let d = levenshtein(input, &c.to_ascii_lowercase());
        if best.map_or(true, |(_, bd)| d < bd) {
            best = Some((c, d));
        }
    }
    match best {
        Some((c, d)) if d <= 2 => Some(c),
        _ => None,
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == *cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

impl fmt::Display for Dictionary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for sec in &self.sections {
            writeln!(f, "[{}]", sec.name)?;
            for (k, v) in sec.iter() {
                writeln!(f, "{k} = {v}")?;
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

/// Split a whitespace-separated list of frequencies, e.g. `freq = 1m840 3m573`.
pub fn parse_freq_list(s: &str) -> Vec<f64> {
    s.split_whitespace().filter_map(parse_number).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ini() {
        let d = Dictionary::parse(
            r#"
            [global]
            hardware = "sig_gen"
            samprate = 2.4m ; comment
            [band]
            freq = 14m074000
            low = -5000
            enable = yes
            "#,
        )
        .unwrap();
        assert_eq!(d.get_string("global", "hardware", ""), "sig_gen");
        assert_eq!(d.get_double("global", "samprate", 0.0), 2.4e6);
        assert_eq!(d.get_double("band", "freq", 0.0), 14_074_000.0);
        assert_eq!(d.get_int("band", "low", 0), -5000);
        assert!(d.get_bool("band", "enable", false));
    }

    #[test]
    fn frequency_shorthand() {
        assert_eq!(parse_number("144m488500"), Some(144_488_500.0));
        assert_eq!(parse_number("1m840"), Some(1_840_000.0));
        assert_eq!(parse_number("29m7"), Some(29_700_000.0));
        assert_eq!(parse_number("912k"), Some(912_000.0));
    }

    #[test]
    fn comments_and_quotes() {
        let d = Dictionary::parse("[a]\nkey = \"x;y\" # z\n").unwrap();
        assert_eq!(d.get_string("a", "key", ""), "x;y");
    }

    #[test]
    fn unknown_boolean_keeps_default() {
        // iniparser only looks at the first character and falls back to the
        // caller's default for anything it does not recognise.
        let d = Dictionary::parse("[s]\na = maybe\nb = yes\nc = 0\nd = on\n").unwrap();
        assert!(d.get_bool("s", "a", true));
        assert_eq!(d.get_bool("s", "a", false), false);
        assert!(d.get_bool("s", "b", false));
        assert!(!d.get_bool("s", "c", true));
        assert!(d.get_bool("s", "d", false));
        assert_eq!(parse_bool_opt("perhaps"), None);
        assert_eq!(parse_bool_opt("TRUE"), Some(true));
        assert_eq!(parse_bool_opt("off"), Some(false));
    }

    #[test]
    fn frequency_thousands_separators() {
        assert_eq!(parse_number("14,074,000"), Some(14_074_000.0));
        // parse_frequency treats ',' as a radix marker, not a decimal point.
        assert_eq!(parse_number("14,074"), Some(14_074.0));
    }

    #[test]
    fn duplicate_keys_are_last_wins_like_iniparser() {
        let d = Dictionary::parse("[s]\ngain = 10\ngain = 20\nGAIN = 30\n").unwrap();
        assert_eq!(d.get_int("s", "gain", 0), 30);
        // The key is still stored once, under its first spelling.
        assert_eq!(d.section("s").unwrap().keys().count(), 1);

        // Repeating a section header merges into the same section.
        let d = Dictionary::parse("[s]\na = 1\n[t]\nb = 2\n[s]\na = 3\nc = 4\n").unwrap();
        assert_eq!(d.section("s").unwrap().get_int("a", 0), 3);
        assert_eq!(d.section("s").unwrap().get_int("c", 0), 4);
        assert_eq!(d.section("t").unwrap().get_int("b", 0), 2);
        assert_eq!(d.section("s").unwrap().keys().count(), 2);
        let named = d
            .section_names()
            .filter(|s| !s.eq_ignore_ascii_case("global"))
            .count();
        assert_eq!(named, 2);
    }

    #[test]
    fn merge_is_last_wins_per_key() {
        let mut d = Dictionary::parse("[s]\na = 1\nb = 2\n").unwrap();
        d.merge(Dictionary::parse("[s]\nb = 3\n").unwrap());
        assert_eq!(d.get_int("s", "a", 0), 1);
        assert_eq!(d.get_int("s", "b", 0), 3);
    }

    #[test]
    fn second_section_precedence_helpers_match_c() {
        // config2_getstring() looks in the second table/section first.
        let d = Dictionary::parse("[sec1]\nkey = one\n[sec2]\nkey = two\n").unwrap();
        assert_eq!(d.get2_string("sec1", "sec2", "only1", "def"), "def");
        assert_eq!(d.get2_string("sec1", "sec2", "key", "def"), "two");
        assert_eq!(d.get2_int("sec1", "sec2", "key", 0), 0);
    }

    #[test]
    fn unknown_keys_are_warnings_with_suggestions() {
        let d = Dictionary::parse("[global]\nsamprte = 24000\ntotally-bogus = 1\n").unwrap();
        let issues = d.unknown_keys("global", &["samprate", "hardware"]);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].key, "samprte");
        assert_eq!(issues[0].suggestion.as_deref(), Some("samprate"));
        assert_eq!(
            issues[0].to_string(),
            "[global] key \"samprte\": did you mean \"samprate\"?"
        );
        assert_eq!(issues[1].suggestion, None);
        assert_eq!(
            issues[1].to_string(),
            "[global] key \"totally-bogus\" not found"
        );
        // Validation is advisory; the dictionary is unchanged.
        assert_eq!(d.get_string("global", "samprte", ""), "24000");
        assert!(d.unknown_keys("missing", &["x"]).is_empty());
    }

    #[test]
    fn dropin_directory_merges_conf_files_in_order() {
        let dir = temp_dir("dropin-order");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("20-second.conf"), "[global]\noverlap = 7\n").unwrap();
        fs::write(dir.join("10-first.conf"), "[global]\ngain = 5\n").unwrap();
        // Non-.conf files and subdirectories are ignored.
        fs::write(dir.join("notes.txt"), "ignored").unwrap();
        fs::create_dir_all(dir.join("sub.conf")).unwrap();

        let d = Dictionary::load_with_dropins(&dir).unwrap();
        assert_eq!(d.get_int("global", "gain", 0), 5);
        assert_eq!(d.get_int("global", "overlap", 0), 7);
        remove_dir(&dir);
    }

    #[test]
    fn existing_file_wins_over_dropin_directory() {
        let dir = temp_dir("file-vs-dropin");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("radiod.conf");
        fs::write(&file, "[global]\ngain = 1\n").unwrap();
        let dropin = dir.join("radiod.conf.d");
        fs::create_dir_all(&dropin).unwrap();
        fs::write(dropin.join("01-x.conf"), "[global]\ngain = 9\n").unwrap();

        let d = Dictionary::load_with_dropins(&file).unwrap();
        assert_eq!(d.get_int("global", "gain", 0), 1);

        // Without the primary file, the .d directory is used.
        fs::remove_file(&file).unwrap();
        let d = Dictionary::load_with_dropins(&file).unwrap();
        assert_eq!(d.get_int("global", "gain", 0), 9);
        remove_dir(&dir);
    }

    #[test]
    fn empty_config_directory_is_fatal() {
        let dir = temp_dir("empty-dir");
        fs::create_dir_all(&dir).unwrap();
        let err = Dictionary::load_with_dropins(&dir).unwrap_err();
        assert!(err.to_string().contains("empty config directory"));
        remove_dir(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "ka9q-radio-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn remove_dir(p: &Path) {
        let _ = fs::remove_dir_all(p);
    }
}
