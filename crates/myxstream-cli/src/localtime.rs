//! The local UTC offset for `cli.log` timestamps (the
//! timestamp is local time).
//!
//! The C library derives local time from `TZ` and the system zone
//! database. Calling libc would need `unsafe`, so the CLI reads
//! the same inputs itself: `TZ` (unset → `/etc/localtime`; empty → UTC;
//! `:` prefix stripped; a zone file under `/usr/share/zoneinfo` or an
//! absolute path; otherwise a POSIX TZ rule string), the `TZif` transitions,
//! and the `TZif` footer rule for times after the last transition (RFC 8536).
//! Anything unreadable falls back to UTC, as glibc does.

use std::path::{Path, PathBuf};

const ZONEINFO: &str = "/usr/share/zoneinfo";
const LOCALTIME: &str = "/etc/localtime";
/// The largest `TZif` file read (real ones are a few KiB).
const MAX_TZIF_BYTES: u64 = 1024 * 1024;

/// A time zone: its transitions and/or its POSIX rule.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Zone {
    /// `(transition time, UTC offset from then on)`, ascending.
    transitions: Vec<(i64, i32)>,
    /// The offset before the first transition (`TZif` type 0).
    initial: i32,
    /// The rule for times after the last transition (or for all times).
    rule: Option<Rule>,
}

impl Zone {
    /// The zone of this process (`TZ`, else `/etc/localtime`), UTC when none
    /// can be read.
    pub(crate) fn from_process() -> Self {
        Self::from_tz(std::env::var("TZ").ok().as_deref())
    }

    fn from_tz(tz: Option<&str>) -> Self {
        let Some(tz) = tz else {
            return read_tzif(Path::new(LOCALTIME)).unwrap_or_default();
        };
        let tz = tz.strip_prefix(':').unwrap_or(tz);
        if tz.is_empty() {
            return Self::default();
        }
        let path = if tz.starts_with('/') {
            PathBuf::from(tz)
        } else if tz.split('/').any(|part| part == "..") {
            // Never look outside the zone database for a relative name.
            PathBuf::new()
        } else {
            Path::new(ZONEINFO).join(tz)
        };
        if let Some(zone) = read_tzif(&path) {
            return zone;
        }
        Rule::parse(tz).map_or_else(Self::default, |rule| Self {
            transitions: Vec::new(),
            initial: rule.std_offset,
            rule: Some(rule),
        })
    }

    /// The UTC offset in seconds at Unix time `at`.
    pub(crate) fn offset_at(&self, at: i64) -> i32 {
        match self.transitions.last() {
            None => self
                .rule
                .as_ref()
                .map_or(self.initial, |rule| rule.offset_at(at)),
            Some((last, offset)) => {
                if at >= *last
                    && let Some(rule) = &self.rule
                {
                    return rule.offset_at(at);
                }
                let index = self.transitions.partition_point(|(time, _)| *time <= at);
                match index.checked_sub(1) {
                    None => self.initial,
                    Some(found) => self
                        .transitions
                        .get(found)
                        .map_or(*offset, |(_, offset)| *offset),
                }
            }
        }
    }
}

/// Reads a `TZif` file (RFC 8536), version 1 or 2+.
fn read_tzif(path: &Path) -> Option<Zone> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_TZIF_BYTES).read_to_end(&mut bytes).ok()?;
    parse_tzif(&bytes)
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, tail) = (self.bytes.get(..count)?, self.bytes.get(count..)?);
        self.bytes = tail;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    }
}

struct Counts {
    isut: usize,
    isstd: usize,
    leap: usize,
    time: usize,
    types: usize,
    chars: usize,
}

impl Counts {
    /// The size of one data block with `time_size`-byte times, or `None` on
    /// overflow.
    fn block_bytes(&self, time_size: usize) -> Option<usize> {
        let times = self.time.checked_mul(time_size.checked_add(1)?)?;
        let types = self.types.checked_mul(6)?;
        let leaps = self.leap.checked_mul(time_size.checked_add(4)?)?;
        times
            .checked_add(types)?
            .checked_add(self.chars)?
            .checked_add(leaps)?
            .checked_add(self.isstd)?
            .checked_add(self.isut)
    }
}

fn header(reader: &mut Reader<'_>) -> Option<(u8, Counts)> {
    if reader.take(4)? != b"TZif" {
        return None;
    }
    let version = *reader.take(1)?.first()?;
    reader.take(15)?;
    let mut next = || reader.u32().and_then(|value| usize::try_from(value).ok());
    Some((
        version,
        Counts {
            isut: next()?,
            isstd: next()?,
            leap: next()?,
            time: next()?,
            types: next()?,
            chars: next()?,
        },
    ))
}

fn parse_tzif(bytes: &[u8]) -> Option<Zone> {
    let mut reader = Reader { bytes };
    let (version, counts) = header(&mut reader)?;
    let (time_size, counts) = if version >= b'2' {
        // Skip the 32-bit block; the 64-bit one follows with its header.
        reader.take(counts.block_bytes(4)?)?;
        let (_, counts) = header(&mut reader)?;
        (8, counts)
    } else {
        (4, counts)
    };
    // The counts must fit the bytes left before anything is allocated.
    if counts.block_bytes(time_size)? > reader.bytes.len() {
        return None;
    }
    let mut times = Vec::with_capacity(counts.time);
    for _ in 0..counts.time {
        let raw = reader.take(time_size)?;
        let time = if time_size == 8 {
            i64::from_be_bytes(raw.try_into().ok()?)
        } else {
            i64::from(i32::from_be_bytes(raw.try_into().ok()?))
        };
        times.push(time);
    }
    let indices = reader.take(counts.time)?.to_vec();
    let mut offsets = Vec::with_capacity(counts.types);
    for _ in 0..counts.types {
        let raw = reader.take(6)?;
        let offset = i32::from_be_bytes(raw.get(..4)?.try_into().ok()?);
        offsets.push(offset);
    }
    let rest = counts
        .chars
        .checked_add(counts.leap.checked_mul(time_size.checked_add(4)?)?)?
        .checked_add(counts.isstd)?
        .checked_add(counts.isut)?;
    reader.take(rest)?;
    let rule = if version >= b'2' {
        let footer = std::str::from_utf8(reader.bytes).ok()?;
        let footer = footer.strip_prefix('\n')?.split('\n').next()?;
        Rule::parse(footer)
    } else {
        None
    };
    let transitions = times
        .into_iter()
        .zip(indices)
        .map(|(time, index)| Some((time, *offsets.get(usize::from(index))?)))
        .collect::<Option<Vec<_>>>()?;
    Some(Zone {
        transitions,
        initial: offsets.first().copied().unwrap_or(0),
        rule,
    })
}

/// A POSIX TZ rule: `std offset [dst [offset] [,start[/time],end[/time]]]`.
#[derive(Clone, Debug, PartialEq)]
struct Rule {
    /// UTC offset of standard time, in seconds east.
    std_offset: i32,
    /// Daylight time: its offset and when it starts and ends.
    dst: Option<(i32, Transition, Transition)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Day {
    /// `Jn`: day 1–365, February 29 never counted.
    Julian(i64),
    /// `n`: zero-based day 0–365.
    Zero(i64),
    /// `Mm.w.d`: weekday `d` of week `w` (5 = last) of month `m`.
    Month(i64, i64, i64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Transition {
    day: Day,
    /// Seconds after local midnight (may be negative or exceed a day).
    time: i64,
}

impl Rule {
    fn parse(text: &str) -> Option<Self> {
        let mut rest = text;
        skip_name(&mut rest)?;
        let std_offset = -parse_offset(&mut rest)?;
        if rest.is_empty() {
            return Some(Self {
                std_offset,
                dst: None,
            });
        }
        skip_name(&mut rest)?;
        let dst_offset = if rest.is_empty() || rest.starts_with(',') {
            std_offset + 3600
        } else {
            -parse_offset(&mut rest)?
        };
        let (start, end) = if rest.is_empty() {
            // glibc's default for a rule without dates (US rules).
            (
                Transition {
                    day: Day::Month(3, 2, 0),
                    time: 7200,
                },
                Transition {
                    day: Day::Month(11, 1, 0),
                    time: 7200,
                },
            )
        } else {
            rest = rest.strip_prefix(',')?;
            let start = parse_transition(&mut rest)?;
            rest = rest.strip_prefix(',')?;
            let end = parse_transition(&mut rest)?;
            (start, end)
        };
        if !rest.is_empty() {
            return None;
        }
        Some(Self {
            std_offset,
            dst: Some((dst_offset, start, end)),
        })
    }

    fn offset_at(&self, at: i64) -> i32 {
        let Some((dst_offset, start, end)) = self.dst else {
            return self.std_offset;
        };
        // Saturating: an absurd `at` gives a wrong year, never a panic.
        let local = at.saturating_add(i64::from(self.std_offset));
        let year = civil_from_days(local.div_euclid(86_400).clamp(-MAX_DAYS, MAX_DAYS)).0;
        let start_at = start
            .local_seconds(year)
            .saturating_sub(i64::from(self.std_offset));
        let end_at = end
            .local_seconds(year)
            .saturating_sub(i64::from(dst_offset));
        let in_dst = if start_at < end_at {
            start_at <= at && at < end_at
        } else {
            !(end_at <= at && at < start_at)
        };
        if in_dst { dst_offset } else { self.std_offset }
    }
}

impl Transition {
    /// Local seconds since the epoch of this transition in `year`.
    fn local_seconds(self, year: i64) -> i64 {
        let leap = is_leap(year);
        let jan1 = days_from_civil(year, 1, 1);
        let days = match self.day {
            Day::Julian(day) => jan1 + day - 1 + i64::from(leap && day >= 60),
            Day::Zero(day) => jan1 + day,
            Day::Month(month, week, weekday) => {
                let first = days_from_civil(year, month, 1);
                let first_weekday = (first + 4).rem_euclid(7);
                // `week` is 1–5 (parse), so at most one step back.
                let mut day = 1 + (weekday - first_weekday).rem_euclid(7) + (week - 1) * 7;
                if day > days_in_month(year, month) {
                    day -= 7;
                }
                first + day - 1
            }
        };
        days.saturating_mul(86_400).saturating_add(self.time)
    }
}

fn skip_name(rest: &mut &str) -> Option<()> {
    if let Some(quoted) = rest.strip_prefix('<') {
        let end = quoted.find('>')?;
        *rest = quoted.get(end + 1..)?;
        return Some(());
    }
    let length = rest
        .find(|character: char| !character.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    if length < 3 {
        return None;
    }
    *rest = rest.get(length..)?;
    Some(())
}

/// The largest hour of a zone offset (glibc: `hh` 0–24).
const MAX_OFFSET_HOURS: i64 = 24;
/// The largest hour of a transition time (POSIX.1-2024 and glibc: ±167).
const MAX_RULE_HOURS: i64 = 167;

/// `[+-]hh[:mm[:ss]]` in seconds (POSIX sign: positive is west).
fn parse_offset(rest: &mut &str) -> Option<i32> {
    let seconds = parse_clock(rest, MAX_OFFSET_HOURS)?;
    i32::try_from(seconds).ok()
}

/// `[+-]hh[:mm[:ss]]` with `hh ≤ max_hours` and `mm`, `ss ≤ 59`; anything
/// out of range is `None` (the caller falls back to UTC, as glibc does).
fn parse_clock(rest: &mut &str, max_hours: i64) -> Option<i64> {
    let negative = rest.starts_with('-');
    if rest.starts_with(['+', '-']) {
        *rest = rest.get(1..)?;
    }
    let mut total: i64 = 0;
    for (index, (unit, max)) in [(3600, max_hours), (60, 59), (1, 59)]
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            match rest.strip_prefix(':') {
                Some(after) => *rest = after,
                None => break,
            }
        }
        let value = number(rest)?;
        if value > max {
            return None;
        }
        total = total.checked_add(value.checked_mul(unit)?)?;
    }
    Some(if negative { -total } else { total })
}

/// A run of at most nine ASCII digits (every valid field fits; a longer
/// run is out of range anyway).
fn number(rest: &mut &str) -> Option<i64> {
    let digits = rest
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits == 0 || digits > 9 {
        return None;
    }
    let value = rest.get(..digits)?.parse().ok()?;
    *rest = rest.get(digits..)?;
    Some(value)
}

/// `Jn`, `n` or `Mm.w.d`, then an optional `/time`, each field within
/// glibc's ranges (`Jn` 1–365, `n` 0–365, month 1–12, week 1–5, weekday
/// 0–6, time ±167 h).
fn parse_transition(rest: &mut &str) -> Option<Transition> {
    let day = if let Some(after) = rest.strip_prefix('J') {
        *rest = after;
        let day = number(rest)?;
        (1..=365).contains(&day).then_some(Day::Julian(day))?
    } else if let Some(after) = rest.strip_prefix('M') {
        *rest = after;
        let month = number(rest)?;
        *rest = rest.strip_prefix('.')?;
        let week = number(rest)?;
        *rest = rest.strip_prefix('.')?;
        let weekday = number(rest)?;
        let valid =
            (1..=12).contains(&month) && (1..=5).contains(&week) && (0..=6).contains(&weekday);
        valid.then_some(Day::Month(month, week, weekday))?
    } else {
        let day = number(rest)?;
        (0..=365).contains(&day).then_some(Day::Zero(day))?
    };
    let time = if let Some(after) = rest.strip_prefix('/') {
        *rest = after;
        parse_clock(rest, MAX_RULE_HOURS)?
    } else {
        7200
    };
    Some(Transition { day, time })
}

const fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

const fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from the Unix epoch to a date in the proleptic Gregorian calendar.
/// The day range `offset_at` evaluates rules in (about ±1 million years),
/// so the civil arithmetic below cannot overflow.
const MAX_DAYS: i64 = 365_000_000;

const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The proleptic Gregorian `(year, month, day)` of a day count (Hinnant).
const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

#[cfg(test)]
mod tests;
