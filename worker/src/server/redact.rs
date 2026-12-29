//! Bounded, fail-closed redaction of guest log text and, for secret values, of the result.
//!
//! The secrets are the claim strings of the execution credential. A secret of eight or more
//! characters is protected by its eight-character windows: no output line contains eight
//! consecutive characters of it. A secret shorter than eight characters is protected whole.
//! Matching is by character, so a replaced run never splits a character.
//!
//! The work is bounded three times. Building the matcher is capped by [`MAX_WINDOWS`] distinct
//! windows and [`MAX_BUILD_STEPS`] examined windows, both enforced as each window is inserted,
//! and it ends at the execution's deadline. Scanning is capped per execution by
//! [`SCAN_BUDGET_CHARS`]. When any cap is exceeded the execution fails closed: every log line is dropped and the logs become the single line
//! [`MARKER`]. Text is redacted in full and only then cut to [`LINE_CHARS`], so a secret that
//! crosses the cut point is gone before the cut. An invocation's stdout is redacted whole in
//! the same way and only then cut into lines of [`STDOUT_LINE_CHARS`].
//!
//! The attempt's workspace secret values have a matcher of their own, whose marker is
//! [`SECRET_MARKER`]. It also matches the base64 forms of a value (standard and URL-safe, at
//! any alignment inside a longer encoded text) and reads text through percent and backslash
//! escapes. It is applied to log lines, stdout, error texts and every string, key and number
//! of the handler result. It does not find a value that a guest transforms in another way.
//!
//! The guest's log lines are also read as one text, joined by line breaks, so a value of
//! several lines that is printed one line per record is found however short its lines are. A
//! record is therefore kept as written until no later record can complete a match in it. Every
//! such buffer, and every other plaintext copy this module makes, is overwritten when dropped.

use crate::host::secrets::{Scrubbed, wipe};
use std::collections::{HashSet, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// What replaces a protected run, and the only line of an over-budget execution.
pub const MARKER: &str = "<redacted>";
/// What replaces a secret value.
pub const SECRET_MARKER: &str = "[REDACTED]";
/// The most distinct windows of the secret values' matcher. It holds every encoded form, so
/// the values of one attempt fit up to about 256 KiB together.
pub const MAX_SECRET_WINDOWS: usize = 1 << 21;
/// A line of a multi-line secret value of at least this many characters is protected whole.
const MIN_SECRET_LINE_CHARS: usize = 4;
/// The most characters of one log line in a result (`logs` of the result schema).
pub const LINE_CHARS: usize = 8192;
/// The most log lines of a result.
pub const MAX_LINES: usize = 1000;
/// The most stdout characters of one log line, so a formatted stdout line fits [`LINE_CHARS`].
pub const STDOUT_LINE_CHARS: usize = 4096;
/// The most distinct secret windows the matcher holds.
pub const MAX_WINDOWS: usize = 1 << 20;
/// The most characters one execution scans for redaction.
pub const SCAN_BUDGET_CHARS: usize = 4 << 20;
/// The most secret windows one build examines, duplicates included.
pub const MAX_BUILD_STEPS: usize = 4 << 20;
/// How many windows a build examines between looks at the clock.
const CLOCK_INTERVAL: usize = 4096;
const WINDOW: usize = 8;

/// Keys are already mixed; the set uses them as their own hash.
#[derive(Default)]
struct Identity(u64);

impl Hasher for Identity {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*byte);
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = value;
    }
}

type Keys = HashSet<u64, BuildHasherDefault<Identity>>;

fn step(hash: u64, c: char) -> u64 {
    (hash ^ u64::from(u32::from(c))).wrapping_mul(0x0000_0100_0000_01b3)
}

/// The set key of a window of `length` characters with FNV-1a hash `hash`.
fn key(hash: u64, length: usize) -> u64 {
    let mut z = hash ^ (length as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The redaction matcher of one execution.
pub struct Redactor {
    keys: Keys,
    /// Which lengths from one to `WINDOW` have any secret, so absent lengths cost nothing.
    lengths: [bool; WINDOW + 1],
    starts: [bool; 256],
    /// Set when building the matcher exceeded a bound: every log is replaced by the marker.
    overflow: bool,
    /// How many secret windows building the matcher examined.
    examined: usize,
}

impl Redactor {
    /// Builds the matcher over the secrets' characters, in work linear in their total length.
    ///
    /// The bounds are enforced as each window is inserted, never after a whole claim: the set
    /// stops at [`MAX_WINDOWS`] distinct windows, the build examines at most
    /// [`MAX_BUILD_STEPS`] windows, and it looks at the clock and at `cancelled` as it goes, so
    /// it ends at `until` or at a cancel whatever the claims hold. Past any bound, or on either
    /// interruption, the matcher fails closed; the caller's outcome is then the interruption.
    pub fn new<'a>(
        secrets: impl IntoIterator<Item = &'a str>,
        until: Instant,
        cancelled: &AtomicBool,
    ) -> Self {
        let mut redactor = Self::empty();
        redactor.add(secrets, MAX_WINDOWS, until, cancelled);
        redactor
    }

    fn empty() -> Self {
        Self {
            keys: Keys::default(),
            lengths: [false; WINDOW + 1],
            starts: [false; 256],
            overflow: false,
            examined: 0,
        }
    }

    /// The matcher of an attempt's secret values, in every form it looks for. It fails closed
    /// like [`Redactor::new`].
    fn for_values<'a>(
        values: impl Iterator<Item = &'a str>,
        until: Instant,
        cancelled: &AtomicBool,
    ) -> Self {
        let mut redactor = Self::empty();
        for value in values {
            let form = |text: &str| Scrubbed(text.as_bytes().to_vec());
            let mut forms = vec![form(value)];
            // The characters of the base64 text that depend on the value, for each of the three
            // ways a longer text can place it, padding included.
            for (before, skip) in [(0, 0), (1, 2), (2, 3)] {
                let mut bytes = Scrubbed(Vec::with_capacity(before + value.len()));
                bytes.resize(before, 0);
                bytes.extend_from_slice(value.as_bytes());
                let encoded = Scrubbed(base64(&bytes).into_bytes());
                forms.push(Scrubbed(encoded[skip..].to_vec()));
            }
            if value.contains('\n') {
                forms.extend(
                    value
                        .lines()
                        .filter(|line| line.trim().chars().count() >= MIN_SECRET_LINE_CHARS)
                        .map(form),
                );
            }
            // Every form is a whole string or ASCII, so each one is UTF-8.
            redactor.add(
                forms
                    .iter()
                    .filter_map(|form| std::str::from_utf8(form).ok()),
                MAX_SECRET_WINDOWS,
                until,
                cancelled,
            );
            if redactor.overflow {
                break;
            }
        }
        redactor
    }

    fn add<'a>(
        &mut self,
        secrets: impl IntoIterator<Item = &'a str>,
        max_windows: usize,
        until: Instant,
        cancelled: &AtomicBool,
    ) {
        for secret in secrets {
            let chars = chars_of(secret);
            if chars.is_empty() {
                continue;
            }
            let length = chars.len().min(WINDOW);
            self.lengths[length] = true;
            for window in chars.windows(length) {
                if self.examined >= MAX_BUILD_STEPS
                    || (self.examined.is_multiple_of(CLOCK_INTERVAL)
                        && (cancelled.load(Ordering::Acquire) || Instant::now() >= until))
                {
                    self.fail_closed();
                    return;
                }
                self.examined += 1;
                self.starts[start(window[0])] = true;
                let hash = window
                    .iter()
                    .fold(0xcbf2_9ce4_8422_2325, |h, c| step(h, *c));
                self.keys.insert(key(hash, length));
                if self.keys.len() > max_windows {
                    self.fail_closed();
                    return;
                }
            }
        }
    }

    /// Calls `hit` with each run of `chars` that is protected, as (start, length).
    fn matches(&self, chars: &[char], mut hit: impl FnMut(usize, usize)) {
        for at in 0..chars.len() {
            if !self.starts[start(chars[at])] {
                continue;
            }
            let mut hash = 0xcbf2_9ce4_8422_2325;
            for length in 1..=WINDOW.min(chars.len() - at) {
                hash = step(hash, chars[at + length - 1]);
                if self.lengths[length] && self.keys.contains(&key(hash, length)) {
                    hit(at, length);
                }
            }
        }
    }

    /// Marks what is protected in `chars` as it stands, URL-safe base64 read as standard, and
    /// through percent and backslash escapes.
    fn mark_forms(&self, chars: &[char], covered: &mut [bool]) {
        self.matches(chars, |at, length| covered[at..at + length].fill(true));
        let has = |wanted: &[char]| chars.iter().any(|c| wanted.contains(c));
        let mut views = Vec::new();
        if has(&['-', '_']) {
            views.push(Scrubbed(
                chars
                    .iter()
                    .enumerate()
                    .map(|(at, c)| match c {
                        '-' => ('+', at, at + 1),
                        '_' => ('/', at, at + 1),
                        c => (*c, at, at + 1),
                    })
                    .collect(),
            ));
        }
        if has(&['%']) {
            views.push(percent_decoded(chars, false));
        }
        if has(&['+']) {
            views.push(percent_decoded(chars, true));
        }
        if has(&['\\']) {
            views.push(unescaped(chars));
        }
        for view in views {
            let decoded = Scrubbed(view.iter().map(|(c, _, _)| *c).collect());
            self.matches(&decoded, |at, length| {
                covered[view[at].1..view[at + length - 1].2].fill(true);
            });
        }
    }

    fn fail_closed(&mut self) {
        self.keys = Keys::default();
        self.overflow = true;
    }

    /// How many secret windows building the matcher examined.
    #[cfg(test)]
    pub fn examined(&self) -> usize {
        self.examined
    }

    /// Whether the secrets were too many for the matcher.
    pub fn overflowed(&self) -> bool {
        self.overflow
    }

    /// Redacts `text` in full, then cuts the result to [`LINE_CHARS`]. `budget` is the
    /// execution's remaining scan budget in characters; `None` is returned, and the caller
    /// must fail closed, when the text does not fit.
    pub fn line(&self, text: &str, budget: &mut usize) -> Option<String> {
        self.redact(text, budget, LINE_CHARS)
    }

    /// As [`Redactor::line`], cutting the redacted result to `cap` characters.
    fn redact(&self, text: &str, budget: &mut usize, cap: usize) -> Option<String> {
        if self.overflow {
            return None;
        }
        let chars = chars_of(text);
        *budget = budget.checked_sub(chars.len())?;
        let mut covered = vec![false; chars.len()];
        self.matches(&chars, |at, length| covered[at..at + length].fill(true));
        Some(render(&chars, &covered, None, cap))
    }
}

/// Replaces each covered run by one marker, stopping once `cap` characters are written. A run
/// that holds any part of a secret value takes [`SECRET_MARKER`].
fn render(chars: &[char], covered: &[bool], values: Option<&[bool]>, cap: usize) -> String {
    let value = |at: usize| values.is_some_and(|values| values[at]);
    let mut out = String::new();
    let mut produced = 0;
    let mut at = 0;
    while at < chars.len() && produced < cap {
        if !covered[at] && !value(at) {
            out.push(chars[at]);
            produced += 1;
            at += 1;
            continue;
        }
        let mut secret = false;
        while at < chars.len() && (covered[at] || value(at)) {
            secret |= value(at);
            at += 1;
        }
        let marker = if secret { SECRET_MARKER } else { MARKER };
        for m in marker.chars().take(cap - produced) {
            out.push(m);
            produced += 1;
        }
    }
    out
}

/// Each decoded character with the range of the characters it was written as.
fn percent_decoded(chars: &[char], plus_is_space: bool) -> Scrubbed<(char, usize, usize)> {
    let byte = |at: usize| -> Option<u8> {
        if chars.get(at) != Some(&'%') {
            return None;
        }
        let high = chars.get(at + 1)?.to_digit(16)?;
        let low = chars.get(at + 2)?.to_digit(16)?;
        u8::try_from(high * 16 + low).ok()
    };
    let mut out = Scrubbed(Vec::with_capacity(chars.len()));
    let mut at = 0;
    while at < chars.len() {
        if let Some(first) = byte(at) {
            // One UTF-8 character, each of its bytes escaped.
            let length = match first {
                0x00..=0x7f => 1,
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => 0,
            };
            let mut bytes = [0; 4];
            let complete =
                (0..length).all(|i| byte(at + 3 * i).map(|byte| bytes[i] = byte).is_some());
            if let Some(c) = complete
                .then(|| std::str::from_utf8(&bytes[..length]).ok())
                .flatten()
                .and_then(|text| text.chars().next())
            {
                out.push((c, at, at + 3 * length));
                at += 3 * length;
                continue;
            }
        }
        let c = match chars[at] {
            '+' if plus_is_space => ' ',
            c => c,
        };
        out.push((c, at, at + 1));
        at += 1;
    }
    out
}

/// The escapes of JSON and of the usual languages' printed strings.
fn unescaped(chars: &[char]) -> Scrubbed<(char, usize, usize)> {
    let hex = |at: usize, digits: usize| -> Option<u32> {
        (at..at + digits).try_fold(0, |sum, i| Some(sum * 16 + chars.get(i)?.to_digit(16)?))
    };
    let mut out = Scrubbed(Vec::with_capacity(chars.len()));
    let mut at = 0;
    while at < chars.len() {
        let escape = (chars[at] == '\\')
            .then(|| chars.get(at + 1).copied())
            .flatten();
        let decoded = match escape {
            Some('n') => Some(('\n', 2)),
            Some('r') => Some(('\r', 2)),
            Some('t') => Some(('\t', 2)),
            Some('b') => Some(('\u{8}', 2)),
            Some('f') => Some(('\u{c}', 2)),
            Some(c @ ('"' | '\'' | '\\' | '/')) => Some((c, 2)),
            Some('x') => hex(at + 2, 2).and_then(char::from_u32).map(|c| (c, 4)),
            Some('U') => hex(at + 2, 8).and_then(char::from_u32).map(|c| (c, 10)),
            Some('u') => hex(at + 2, 4).and_then(|first| {
                if !(0xd800..0xdc00).contains(&first) {
                    return char::from_u32(first).map(|c| (c, 6));
                }
                let second = (chars.get(at + 6) == Some(&'\\') && chars.get(at + 7) == Some(&'u'))
                    .then(|| hex(at + 8, 4))
                    .flatten()
                    .filter(|second| (0xdc00..0xe000).contains(second))?;
                char::from_u32(0x1_0000 + ((first - 0xd800) << 10) + (second - 0xdc00))
                    .map(|c| (c, 12))
            }),
            _ => None,
        };
        let (c, length) = decoded.unwrap_or((chars[at], 1));
        out.push((c, at, at + length));
        at += length;
    }
    out
}

/// Standard base64 with padding.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = (0..3).fold(0u32, |value, i| {
            (value << 8) | u32::from(chunk.get(i).copied().unwrap_or(0))
        });
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                char::from(ALPHABET[(value >> (18 - 6 * i) & 63) as usize])
            } else {
                '='
            });
        }
    }
    out
}

fn start(c: char) -> usize {
    (u32::from(c).wrapping_mul(0x9e37_79b1) >> 24) as usize
}

/// The characters of `text`, in one allocation that is overwritten when dropped.
fn chars_of(text: &str) -> Scrubbed<char> {
    let mut chars = Scrubbed(Vec::with_capacity(text.len()));
    chars.extend(text.chars());
    chars
}

/// A guest record that a later one can still complete a match in.
struct Pending {
    /// Its place in the lines, or `None` when the line limit dropped it.
    slot: Option<usize>,
    chars: Scrubbed<char>,
    claims: Vec<bool>,
    secret: Vec<bool>,
}

impl Pending {
    fn settle(&self, lines: &mut [String]) {
        if let Some(line) = self.slot.and_then(|slot| lines.get_mut(slot)) {
            *line = render(&self.chars, &self.claims, Some(&self.secret), LINE_CHARS);
        }
    }
}

/// Where a character of the joined guest text stands: its record's number and its position
/// there. The line break between two records stands nowhere.
type Origin = Option<(usize, usize)>;

/// The collected log lines of one execution, redacted.
pub struct Logs {
    redactor: Redactor,
    /// The matcher of the attempt's secret values, when it has any.
    values: Option<Redactor>,
    /// Redacted lines, and an empty place for each record still pending.
    lines: Vec<String>,
    /// The last records, the first of them numbered `settled`.
    pending: VecDeque<Pending>,
    settled: usize,
    /// The end of the joined guest text, where a match can still begin.
    tail: Scrubbed<char>,
    origins: Vec<Origin>,
    budget: usize,
    failed_closed: bool,
}

impl Logs {
    pub fn new(redactor: Redactor) -> Self {
        let failed_closed = redactor.overflowed();
        Self {
            redactor,
            values: None,
            lines: Vec::new(),
            pending: VecDeque::new(),
            settled: 0,
            tail: Scrubbed(Vec::new()),
            origins: Vec::new(),
            budget: SCAN_BUDGET_CHARS,
            failed_closed,
        }
    }

    /// Protects the attempt's secret values in everything that follows. False when they are
    /// too many to protect, or the attempt ended meanwhile: the caller must not use them.
    pub fn protect<'a>(
        &mut self,
        values: impl Iterator<Item = &'a str>,
        until: Instant,
        cancelled: &AtomicBool,
    ) -> bool {
        let matcher = Redactor::for_values(values, until, cancelled);
        let protected = !matcher.overflowed();
        self.values = Some(matcher);
        protected
    }

    /// Redacts `text` of claims and secret values together, then cuts it to `cap` characters.
    fn redact(&mut self, text: &str, cap: usize) -> Option<String> {
        if self.values.is_none() {
            return self.redactor.redact(text, &mut self.budget, cap);
        }
        let chars = chars_of(text);
        let (claims, secret) = self.marks(&chars)?;
        Some(render(&chars, &claims, Some(&secret), cap))
    }

    /// What of `chars` is a claim and what a secret value. `None` past a bound.
    fn marks(&mut self, chars: &[char]) -> Option<(Vec<bool>, Vec<bool>)> {
        let values = self.values.as_ref()?;
        if self.redactor.overflow || values.overflow {
            return None;
        }
        self.budget = self.budget.checked_sub(chars.len())?;
        let mut claims = vec![false; chars.len()];
        self.redactor
            .matches(chars, |at, length| claims[at..at + length].fill(true));
        let mut secret = vec![false; chars.len()];
        values.mark_forms(chars, &mut secret);
        Some((claims, secret))
    }

    /// Joins the record `chars`, whose text starts at `body`, to the guest text before it and
    /// marks every value that runs across records. Records that can no longer change are then
    /// redacted into their places.
    fn join(&mut self, mut record: Pending, body: usize) {
        let number = self.settled + self.pending.len();
        let length = self.tail.len() + 1 + record.chars.len() - body;
        let mut text = Scrubbed(Vec::with_capacity(length));
        let mut origins = Vec::with_capacity(length);
        text.extend_from_slice(&self.tail);
        origins.extend_from_slice(&self.origins);
        if number > 0 {
            text.push('\n');
            origins.push(None);
        }
        text.extend_from_slice(&record.chars[body..]);
        origins.extend((body..record.chars.len()).map(|at| Some((number, at))));
        if let Some(values) = &self.values {
            values.matches(&text, |at, length| {
                for (owner, position) in origins[at..at + length].iter().flatten() {
                    let marked = match owner.checked_sub(self.settled) {
                        Some(index) if index < self.pending.len() => &mut self.pending[index],
                        _ => &mut record,
                    };
                    marked.secret[*position] = true;
                }
            });
        }
        self.pending.push_back(record);
        // A match has at most `WINDOW` characters, so it begins at most one short of that back.
        let keep = text.len().saturating_sub(WINDOW - 1);
        self.tail = Scrubbed(text[keep..].to_vec());
        self.origins = origins.split_off(keep);
        let oldest = self
            .origins
            .iter()
            .flatten()
            .map(|(owner, _)| *owner)
            .next()
            .unwrap_or(number + 1);
        while self.settled < oldest {
            let Some(record) = self.pending.pop_front() else {
                break;
            };
            record.settle(&mut self.lines);
            self.settled += 1;
        }
    }

    fn fail(&mut self) {
        self.failed_closed = true;
        self.lines.clear();
        self.pending.clear();
    }

    /// The handler result without the secret values: in every string, key and number of its
    /// JSON. Unchanged bytes when it holds none, or is not JSON (which no result envelope
    /// carries). A value the walk cannot replace withholds the whole result.
    pub fn redact_result(&self, mut result: Scrubbed<u8>) -> Scrubbed<u8> {
        let Some(values) = &self.values else {
            return result;
        };
        if serde_json::from_slice::<serde::de::IgnoredAny>(&result).is_err() {
            return result;
        }
        // Numbers first, as written: parsing one can lose the digits a value is found by.
        let numbers = scrub_numbers(values, &result);
        let text: &[u8] = numbers.as_ref().map_or(&result, |numbers| numbers);
        let withheld = || Scrubbed(format!("\"{SECRET_MARKER}\"").into_bytes());
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(text) else {
            return withheld();
        };
        let mut json = Json(json);
        let out = if scrub(values, &mut json.0) {
            let mut out = Scrubbed(Vec::with_capacity(text.len()));
            if serde_json::to_writer(&mut out, &json.0).is_err() {
                return withheld();
            }
            out
        } else if let Some(numbers) = numbers {
            numbers
        } else {
            std::mem::replace(&mut result, Scrubbed(Vec::new()))
        };
        let chars = chars_of(&String::from_utf8_lossy(&out));
        let mut left = false;
        values.matches(&chars, |_, _| left = true);
        if left {
            return withheld();
        }
        out
    }

    /// Adds one log line of the host's own, redacted. Past [`MAX_LINES`] lines are dropped;
    /// past the scan budget the execution fails closed. Returns whether the line was kept.
    pub fn push(&mut self, text: &str) -> bool {
        if self.failed_closed || self.lines.len() >= MAX_LINES {
            return false;
        }
        match self.redact(text, LINE_CHARS) {
            Some(line) => {
                self.lines.push(line);
                true
            }
            None => {
                self.fail();
                false
            }
        }
    }

    /// Adds one record the guest wrote, as [`Logs::push`] does, `prefix` being the host's and
    /// `text` the guest's. A secret value is also found across this and the records before it.
    pub fn push_guest(&mut self, prefix: &str, text: &str) -> bool {
        let mut line = Scrubbed(Vec::with_capacity(prefix.len() + text.len()));
        line.extend_from_slice(prefix.as_bytes());
        line.extend_from_slice(text.as_bytes());
        // Two strings end to end are UTF-8.
        let line = std::str::from_utf8(&line).unwrap_or_default();
        if self.values.is_none() {
            return self.push(line);
        }
        if self.failed_closed {
            return false;
        }
        // A record past the line limit is still read: it can complete a value that began in
        // a kept one.
        let chars = chars_of(line);
        let Some((claims, secret)) = self.marks(&chars) else {
            self.fail();
            return false;
        };
        let slot = (self.lines.len() < MAX_LINES).then(|| {
            self.lines.push(String::new());
            self.lines.len() - 1
        });
        let record = Pending {
            slot,
            chars,
            claims,
            secret,
        };
        self.join(record, prefix.chars().count());
        slot.is_some()
    }

    /// Adds an invocation's whole stdout. It is redacted in full and only then cut into lines
    /// of at most [`STDOUT_LINE_CHARS`] characters, so no protected run straddles two lines.
    /// The lines are kept as cut, never rescanned, so markers cannot grow one past
    /// [`LINE_CHARS`]. Returns whether every line was kept.
    pub fn push_stdout(&mut self, text: &str) -> bool {
        if self.failed_closed {
            return false;
        }
        let Some(redacted) = self.redact(text, usize::MAX) else {
            self.fail();
            return false;
        };
        let chars: Vec<char> = redacted.chars().collect();
        chars.chunks(STDOUT_LINE_CHARS).all(|chunk| {
            if self.lines.len() >= MAX_LINES {
                return false;
            }
            let chunk: String = chunk.iter().collect();
            self.lines.push(format!("info {chunk} stream=stdout"));
            true
        })
    }

    /// The lines of the result: every one redacted, or the single marker line.
    pub fn finish(&mut self) -> Vec<String> {
        if self.failed_closed {
            vec![MARKER.to_owned()]
        } else {
            for record in std::mem::take(&mut self.pending) {
                record.settle(&mut self.lines);
                self.settled += 1;
            }
            std::mem::take(&mut self.lines)
        }
    }
}

/// The redacted form of a JSON text, or `None` when it holds no secret value.
fn scrubbed(values: &Redactor, text: &str) -> Option<String> {
    let chars = chars_of(text);
    let mut covered = vec![false; chars.len()];
    values.mark_forms(&chars, &mut covered);
    covered.contains(&true).then(|| {
        render(
            &chars,
            &vec![false; chars.len()],
            Some(&covered),
            usize::MAX,
        )
    })
}

/// Valid JSON with every number that holds part of a secret value replaced by the marker, or
/// `None` when there is none.
fn scrub_numbers(values: &Redactor, json: &[u8]) -> Option<Scrubbed<u8>> {
    let number =
        |byte: u8| byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E');
    let mut out = Scrubbed(Vec::with_capacity(json.len()));
    let (mut at, mut quoted, mut changed) = (0, false, false);
    while at < json.len() {
        let byte = json[at];
        if quoted {
            out.append(&[byte]);
            if byte == b'\\' {
                out.append(json.get(at + 1..at + 2).unwrap_or_default());
                at += 1;
            } else if byte == b'"' {
                quoted = false;
            }
            at += 1;
        } else if byte.is_ascii_digit() || byte == b'-' {
            let end = at + json[at..].iter().take_while(|b| number(**b)).count();
            let chars = Scrubbed(json[at..end].iter().map(|b| char::from(*b)).collect());
            let mut hit = false;
            values.matches(&chars, |_, _| hit = true);
            if hit {
                out.append(format!("\"{SECRET_MARKER}\"").as_bytes());
                changed = true;
            } else {
                out.append(&json[at..end]);
            }
            at = end;
        } else {
            quoted = byte == b'"';
            out.append(&[byte]);
            at += 1;
        }
    }
    changed.then_some(out)
}

/// A parsed result, whose strings and keys are overwritten when it is dropped.
struct Json(serde_json::Value);

impl Drop for Json {
    fn drop(&mut self) {
        overwrite(&mut self.0);
    }
}

fn overwrite(json: &mut serde_json::Value) {
    use serde_json::Value;
    match json {
        Value::String(text) => wipe(std::mem::take(text)),
        Value::Array(items) => items.iter_mut().for_each(overwrite),
        Value::Object(object) => {
            for (key, mut item) in std::mem::take(object) {
                overwrite(&mut item);
                wipe(key);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn scrub(values: &Redactor, json: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    let mut changed = false;
    match json {
        Value::String(text) => {
            if let Some(clean) = scrubbed(values, text) {
                wipe(std::mem::replace(text, clean));
                changed = true;
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= scrub(values, item);
            }
        }
        Value::Object(object) => {
            for (key, mut item) in std::mem::take(object) {
                changed |= scrub(values, &mut item);
                let key = match scrubbed(values, &key) {
                    Some(clean) => {
                        changed = true;
                        wipe(key);
                        clean
                    }
                    None => key,
                };
                object.insert(key, item);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(600)
    }

    fn live() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn full_stdout_is_kept_whole_by_the_record() {
        // A full 65,536-byte stdout is 16 lines of STDOUT_LINE_CHARS.
        let mut logs = Logs::new(Redactor::new(["not-in-output"], soon(), &live()));
        assert!(logs.push_stdout(&"x".repeat(65_536)));
        let line = format!("info {} stream=stdout", "x".repeat(STDOUT_LINE_CHARS));
        let kept = logs.finish();
        assert_eq!(kept.len(), 16);
        assert!(kept.iter().all(|kept| *kept == line));
    }

    #[test]
    fn redacted_stdout_is_cut_once_and_never_cut_again() {
        // Each one-character claim becomes a ten-character marker: 11,000 characters.
        let mut logs = Logs::new(Redactor::new(["e"], soon(), &live()));
        assert!(logs.push_stdout(&"eX".repeat(1000)));
        let kept = logs.finish();
        assert!(kept.iter().all(|line| line.chars().count() <= LINE_CHARS));
        let joined: String = kept
            .iter()
            .map(|line| &line["info ".len()..line.len() - " stream=stdout".len()])
            .collect();
        assert_eq!(joined, format!("{MARKER}X").repeat(1000));
    }

    #[test]
    fn stdout_is_redacted_before_it_is_cut_into_lines() {
        // Each secret straddles the first cut: four characters before it, the rest after.
        for secret in ["pw1234", "abcdefghijkl"] {
            let mut logs = Logs::new(Redactor::new([secret], soon(), &live()));
            let text = format!("{}{secret} tail", "a".repeat(STDOUT_LINE_CHARS - 4));
            assert!(logs.push_stdout(&text));
            let kept = logs.finish();
            assert_eq!(kept.len(), 2);
            let joined: String = kept
                .iter()
                .map(|line| &line["info ".len()..line.len() - " stream=stdout".len()])
                .collect();
            assert_eq!(
                joined,
                format!("{}{MARKER} tail", "a".repeat(STDOUT_LINE_CHARS - 4))
            );
        }
    }

    fn redact(secrets: &[&str], text: &str) -> String {
        let redactor = Redactor::new(secrets.iter().copied(), soon(), &live());
        redactor.line(text, &mut SCAN_BUDGET_CHARS.clone()).unwrap()
    }

    #[test]
    fn a_secret_of_eight_characters_or_more_loses_every_eight_character_window() {
        assert_eq!(redact(&["abcdefghijkl"], "x abcdefgh y"), "x <redacted> y");
        assert_eq!(redact(&["abcdefghijkl"], "x efghijkl y"), "x <redacted> y");
        // Seven characters of the secret are allowed through.
        assert_eq!(redact(&["abcdefghijkl"], "abcdefg"), "abcdefg");
    }

    #[test]
    fn a_short_secret_is_redacted_whole_and_only_whole() {
        assert_eq!(
            redact(&["pw1234"], "a pw1234 b pw123 c"),
            "a <redacted> b pw123 c"
        );
    }

    #[test]
    fn overlapping_and_prefix_sharing_secrets_are_fully_redacted() {
        let out = redact(
            &["abcdefghij", "abcdefghijklmnop", "ijklmnopqr"],
            "<abcdefghijklmnopqr>",
        );
        assert_eq!(out, "<<redacted>>");
    }

    #[test]
    fn multibyte_characters_are_never_split() {
        let out = redact(&["ééééééééé"], "a ééééééééé b");
        assert_eq!(out, "a <redacted> b");
    }

    #[test]
    fn redaction_precedes_the_cut() {
        let secret = "s".repeat(9000);
        let out = redact(&[&secret], &format!("{secret} tail"));
        assert_eq!(out, "<redacted> tail");
        let crossing = "k3y!k3y!k3y!";
        let text = format!("{}{crossing}", "a".repeat(LINE_CHARS - 5));
        let out = redact(&[crossing], &text);
        assert!(!out.contains("k3y!k3y!"), "{}", &out[out.len() - 20..]);
        assert!(out.chars().count() <= LINE_CHARS);
    }

    #[test]
    fn the_output_never_exceeds_the_line_limit() {
        let out = redact(&["a"], &"a".repeat(100_000));
        assert_eq!(out.chars().count(), MARKER.chars().count());
        let out = redact(&["a"], &"ab".repeat(100_000));
        assert_eq!(out.chars().count(), LINE_CHARS);
    }

    fn protecting(value: &str) -> Logs {
        let mut logs = Logs::new(Redactor::new(["claim-value"], soon(), &live()));
        assert!(logs.protect([value].into_iter(), soon(), &live()));
        logs
    }

    #[test]
    fn secret_values_are_redacted_plain_base64_url_encoded_and_escaped() {
        // Characters that base64, URL encoding and JSON each write differently.
        let value = "p@ss w/rd+\"é\\>>?~";
        let standard =
            |prefix: &str, suffix: &str| base64(format!("{prefix}{value}{suffix}").as_bytes());
        let url_safe = |text: String| text.replace('+', "-").replace('/', "_");
        let every_byte: String = value.bytes().map(|b| format!("%{b:02x}")).collect();
        let forms = [
            value.to_owned(),
            standard("", ""),
            standard("", "").trim_end_matches('=').to_owned(),
            standard("u:", ""),
            standard("abcd", "tail"),
            url_safe(standard("", "")),
            url_safe(standard("x", "")),
            every_byte.clone(),
            every_byte.to_uppercase(),
            // `encodeURIComponent` and form encoding.
            "p%40ss%20w%2Frd%2B%22%C3%A9%5C%3E%3E%3F~".to_owned(),
            "p%40ss+w%2Frd%2B%22%C3%A9%5C%3E%3E%3F~".to_owned(),
            standard("", "")
                .replace('+', "%2B")
                .replace('/', "%2F")
                .replace('=', "%3D"),
            serde_json::to_string(value).unwrap(),
            "p@ss w/rd+\\\"\\u00e9\\\\>>?~".to_owned(),
        ];
        for form in forms {
            let mut logs = protecting(value);
            assert!(logs.push(&format!("info <{form}> end")));
            assert!(logs.push_stdout(&format!("out {form}")));
            let lines = logs.finish();
            for line in &lines {
                assert!(line.contains(SECRET_MARKER), "{form}: {line}");
                // Nothing of the form survives but what fewer than eight characters leave.
                let kept: String = form.chars().skip(3).take(10).collect();
                assert!(!line.contains(&kept), "{form}: {line}");
            }
        }
    }

    #[test]
    fn a_claim_keeps_its_own_marker_and_a_short_line_of_a_multi_line_value_is_covered() {
        let mut logs = protecting("-----BEGIN\nqwerty\nzxcvbn\n-----END");
        logs.push("claim-value and qwerty then zxcvbn");
        assert_eq!(logs.finish(), ["<redacted> and [REDACTED] then [REDACTED]"]);
    }

    #[test]
    fn a_value_of_short_lines_is_found_across_the_guests_records() {
        let mut logs = protecting("abc\ndef\nghi");
        assert!(logs.push_guest("info ", "key: abc"));
        // A line of the host's own between them is not part of the guest's text.
        assert!(logs.push("info http status=200"));
        assert!(logs.push_guest("info ", "def"));
        assert!(logs.push_guest("handler error: ", "ghi!"));
        assert_eq!(
            logs.finish(),
            [
                "info key: [REDACTED]",
                "info http status=200",
                "info [REDACTED]",
                "handler error: [REDACTED]!",
            ]
        );
    }

    #[test]
    fn empty_and_one_character_lines_are_found_across_records() {
        let value = "a\n\nb\nc\nd\ne\nf";
        let mut logs = protecting(value);
        assert!(logs.push_guest("info ", "before"));
        for line in value.split('\n') {
            assert!(logs.push_guest("info ", line));
        }
        assert!(logs.push_guest("info ", "after"));
        let mut expected = vec!["info before"];
        expected.extend(value.split('\n').map(|line| match line {
            "" => "info ",
            _ => "info [REDACTED]",
        }));
        expected.push("info after");
        assert_eq!(logs.finish(), expected);
    }

    #[test]
    fn a_value_that_runs_past_the_line_limit_is_redacted_in_the_kept_lines() {
        let mut logs = protecting("abc\ndef\nghi");
        for _ in 1..MAX_LINES {
            assert!(logs.push_guest("info ", "x"));
        }
        assert!(logs.push_guest("info ", "abc"));
        assert!(!logs.push_guest("info ", "def"));
        assert!(!logs.push_guest("info ", "ghi"));
        let lines = logs.finish();
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines[MAX_LINES - 1], "info [REDACTED]");
    }

    #[test]
    fn the_result_is_redacted_in_strings_keys_and_numbers() {
        let logs = protecting("1234567890123");
        let result = logs.redact_result(Scrubbed(
            br#"{"statusCode":200,"body":{"a":"x1234567890123","1234567890123":[1234567890123,5]}}"#
                .to_vec(),
        ));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&result).unwrap(),
            serde_json::json!({"statusCode": 200, "body": {"a": "x[REDACTED]", "[REDACTED]": ["[REDACTED]", 5]}})
        );
        let untouched = br#"{ "b": 1, "a": 2 }"#.to_vec();
        assert_eq!(*logs.redact_result(Scrubbed(untouched.clone())), untouched);
        // Too large for a 64-bit number: found as written.
        let logs = protecting("123456789012345678901234");
        assert_eq!(
            *logs.redact_result(Scrubbed(b"[\"1\",123456789012345678901234]".to_vec())),
            b"[\"1\",\"[REDACTED]\"]"
        );
    }

    #[test]
    fn a_raw_result_that_is_not_json_is_overwritten_when_discarded() {
        use crate::host::secrets::observed;
        let logs = protecting("rawsecretvalue");
        let result = logs.redact_result(Scrubbed(b"rawsecretvalue".to_vec()));
        // Unchanged, so that it fails as an invalid handler result, as before.
        assert_eq!(*result, b"rawsecretvalue");
        observed::take();
        drop(result);
        assert_eq!(observed::take(), [b"rawsecretvalue".to_vec()]);
    }

    #[test]
    fn values_too_large_to_protect_are_refused() {
        let mut logs = Logs::new(Redactor::new(["claim-value"], soon(), &live()));
        let values: Vec<String> = (0..8).map(|seed| distinct(64 * 1024, seed)).collect();
        assert!(!logs.protect(values.iter().map(String::as_str), soon(), &live()));
        // One value as large as an answer may carry is protected.
        assert!(logs.protect([values[0].as_str()].into_iter(), soon(), &live()));
    }

    #[test]
    fn over_budget_fails_closed_to_one_marker_line() {
        let mut logs = Logs::new(Redactor::new(["secretvalue"], soon(), &live()));
        logs.push("kept line");
        for _ in 0..(SCAN_BUDGET_CHARS / 8192 + 2) {
            logs.push(&"x".repeat(8192));
        }
        assert_eq!(logs.finish(), [MARKER]);
        let mut logs = Logs::new(Redactor::new(
            (0..MAX_WINDOWS + 1)
                .map(|i| format!("{i:012}"))
                .collect::<Vec<_>>()
                .iter()
                .map(String::as_str),
            soon(),
            &live(),
        ));
        logs.push("anything");
        assert_eq!(logs.finish(), [MARKER]);
    }

    /// A string of `length` characters in which every eight-character window is distinct: the
    /// characters come from a 20,992-symbol alphabet by a full-period generator.
    fn distinct(length: usize, seed: u64) -> String {
        let mut state = seed;
        (0..length)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                char::from_u32(0x4E00 + ((state >> 33) % 20_992) as u32).unwrap()
            })
            .collect()
    }

    #[test]
    fn an_oversized_claim_stops_at_the_cap_while_it_is_inserted_not_after() {
        // 2.5 M characters is as much claim as one request can carry: far past the cap.
        let claim = distinct(2_500_000, 7);
        let started = Instant::now();
        let redactor = Redactor::new([claim.as_str()], soon(), &live());
        let elapsed = started.elapsed();
        assert!(redactor.overflowed());
        // The cap is exact: the window that crosses it is the last one examined.
        assert_eq!(redactor.examined(), MAX_WINDOWS + 1);
        // A release build builds this in well under a second; a debug build gets a wide bound.
        let bound = if cfg!(debug_assertions) { 20 } else { 1 };
        assert!(elapsed < Duration::from_secs(bound), "{elapsed:?}");
        // And the answer is exactly the marker line, never text.
        let mut logs = Logs::new(redactor);
        logs.push(&claim.chars().take(64).collect::<String>());
        assert_eq!(logs.finish(), [MARKER]);
    }

    #[test]
    fn the_work_over_repeated_claims_is_bounded_by_the_fixed_step_budget() {
        // The same window over and over never grows the set, so only the step budget stops it.
        let repeated = "ab".repeat(1 << 20);
        let redactor = Redactor::new([repeated.as_str(); 8], soon(), &live());
        assert!(redactor.overflowed());
        assert_eq!(redactor.examined(), MAX_BUILD_STEPS);
    }

    #[test]
    fn construction_under_a_passed_deadline_fails_closed_after_at_most_one_clock_interval() {
        let claim = distinct(500_000, 11);
        let redactor = Redactor::new([claim.as_str()], Instant::now(), &live());
        assert!(redactor.overflowed());
        assert_eq!(redactor.examined(), 0);
        let mut logs = Logs::new(redactor);
        logs.push("anything");
        assert_eq!(logs.finish(), [MARKER]);
    }

    #[test]
    fn a_cancel_during_construction_ends_it_within_one_clock_interval() {
        // The claims are an iterator that raises the cancel flag when the build asks for the
        // second one: the cancel arrives while the matcher is being built, at a point the
        // test controls, so no timing is involved.
        // The first claim ends on a clock interval, where the next look at the flag falls.
        let first = distinct(10 * CLOCK_INTERVAL + WINDOW - 1, 5);
        let second = distinct(200_000, 6);
        let cancelled = AtomicBool::new(false);
        let claims = [first.as_str(), second.as_str()]
            .into_iter()
            .enumerate()
            .map(|(index, claim)| {
                if index == 1 {
                    cancelled.store(true, Ordering::Release);
                }
                claim
            });
        let redactor = Redactor::new(claims, soon(), &cancelled);
        assert!(redactor.overflowed());
        // The first claim was inserted in full; the second stopped at its first window.
        assert_eq!(redactor.examined(), 10 * CLOCK_INTERVAL);
        let mut logs = Logs::new(redactor);
        logs.push("anything");
        assert_eq!(logs.finish(), [MARKER]);
    }

    #[test]
    fn a_cancel_that_is_already_set_stops_construction_before_the_first_window() {
        let claim = distinct(500_000, 13);
        let cancelled = AtomicBool::new(true);
        let redactor = Redactor::new([claim.as_str()], soon(), &cancelled);
        assert!(redactor.overflowed());
        assert_eq!(redactor.examined(), 0);
    }
}
