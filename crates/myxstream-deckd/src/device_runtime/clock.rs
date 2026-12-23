//! Runtime clocks and bounded IANA time-zone projection.

use super::{
    Duration, FaceTime, Future, LruCache, Mutex, NonZeroUsize, Pin, Timestamp, ZONE_CACHE_CAPACITY,
    face_time,
};

/// Supplied wall/monotonic clock. Product construction belongs in `main`;
/// deterministic tests never consult process time.
pub(crate) trait RuntimeClock: Send + Sync + std::fmt::Debug {
    fn monotonic(&self) -> Duration;
    fn now(&self) -> Timestamp;
    fn after(&self, seconds: u8) -> Timestamp;

    /// Wait until a deadline expressed on this clock's monotonic axis.
    /// Product clocks translate the remaining delay to Tokio; deterministic
    /// clocks override this to wake on their stepped time source.
    fn sleep_until(&self, deadline: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let delay = deadline.saturating_sub(self.monotonic());
        Box::pin(tokio::time::sleep(delay))
    }

    fn has_zone(&self, _zone: &str) -> bool {
        true
    }

    /// Wall-clock fields in the configured IANA zone (`None` means local).
    fn face_time(&self, zone: Option<&str>) -> FaceTime {
        self.face_time_at(zone, &self.now())
    }

    /// Wall-clock fields for one pass's frozen wall timestamp. Composition
    /// reads only this method, so a clock with time zones overrides it; the
    /// default suits the zone-less test clocks.
    fn face_time_at(&self, _zone: Option<&str>, wall_now: &Timestamp) -> FaceTime {
        face_time(*wall_now)
    }
}

/// Product monotonic/wall clock with bounded, cached `TZif` lookups. Renderer
/// workers call `face_time`, so zone-file I/O never blocks the runtime actor.
#[derive(Debug)]
pub struct SystemRuntimeClock {
    started: std::time::Instant,
    pub(super) zones: ZoneCache,
}

/// Bounded zone-offset cache kept separately so its eviction contract is
/// testable without constructing the product wall-clock seam.
#[derive(Debug)]
pub(crate) struct ZoneCache {
    // Mutex rationale: independent per-device render workers share a small
    // immutable zone cache; a channel would serialize reads and require an
    // owner task for no benefit.
    pub(super) zones: Mutex<LruCache<String, CachedZone>>,
}

#[derive(Debug)]
pub(super) enum CachedZone {
    Zone(ZoneOffsets),
    Fallback(ZoneOffsets),
}

impl CachedZone {
    fn offsets(&self) -> &ZoneOffsets {
        match self {
            Self::Zone(offsets) | Self::Fallback(offsets) => offsets,
        }
    }
}

impl ZoneCache {
    pub(crate) fn new() -> Self {
        Self {
            zones: Mutex::new(LruCache::new(
                NonZeroUsize::new(ZONE_CACHE_CAPACITY).unwrap_or(NonZeroUsize::MIN),
            )),
        }
    }

    pub(crate) fn has_zone(&self, zone: &str) -> bool {
        self.zones.lock().is_ok_and(|mut zones| {
            if let Some(cached) = zones.get(zone) {
                return matches!(cached, CachedZone::Zone(_));
            }
            let (loaded, available) = match ZoneOffsets::load(Some(zone)) {
                Some(offsets) => (CachedZone::Zone(offsets), true),
                None => (
                    CachedZone::Fallback(ZoneOffsets::load(None).unwrap_or_default()),
                    false,
                ),
            };
            zones.put(zone.to_owned(), loaded);
            available
        })
    }

    pub(super) fn offset_at(&self, zone: Option<&str>, utc: time::OffsetDateTime) -> i32 {
        let key = zone.unwrap_or("");
        self.zones.lock().map_or(0, |mut zones| {
            if !zones.contains(key) {
                let loaded = match ZoneOffsets::load(zone) {
                    Some(offsets) => CachedZone::Zone(offsets),
                    None if zone.is_some() => {
                        let zone = zone.unwrap_or_default();
                        tracing::warn!(zone, "unknown clock zone; using the configured local zone");
                        CachedZone::Fallback(ZoneOffsets::load(None).unwrap_or_default())
                    }
                    None => CachedZone::Zone(ZoneOffsets::default()),
                };
                zones.put(key.to_owned(), loaded);
            }
            zones
                .get(key)
                .map_or(0, |cached| cached.offsets().offset_at(utc.unix_timestamp()))
        })
    }

    pub(crate) fn face_time_at(&self, zone: Option<&str>, utc: time::OffsetDateTime) -> FaceTime {
        let offset = self.offset_at(zone, utc);
        let local = time::OffsetDateTime::from_unix_timestamp(
            utc.unix_timestamp().saturating_add(i64::from(offset)),
        )
        .unwrap_or(utc);
        FaceTime::new(
            local.hour(),
            local.minute(),
            local.second(),
            local.day(),
            local.weekday().number_days_from_monday(),
        )
        .with_month(u8::from(local.month()))
    }
}

impl SystemRuntimeClock {
    #[expect(
        clippy::new_without_default,
        reason = "a system seam has no Default so construction remains visible"
    )]
    #[must_use]
    pub fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            zones: ZoneCache::new(),
        }
    }
}

impl RuntimeClock for SystemRuntimeClock {
    fn monotonic(&self) -> Duration {
        self.started.elapsed()
    }

    fn now(&self) -> Timestamp {
        system_timestamp(time::OffsetDateTime::now_utc())
    }

    fn after(&self, seconds: u8) -> Timestamp {
        let value = time::OffsetDateTime::now_utc() + time::Duration::seconds(i64::from(seconds));
        system_timestamp(value)
    }

    /// Whether the configured local zone or an explicit IANA zone can be
    /// loaded by the same bounded `TZif` reader used for rendered clock faces.
    fn has_zone(&self, zone: &str) -> bool {
        self.zones.has_zone(zone)
    }

    fn face_time_at(&self, zone: Option<&str>, wall_now: &Timestamp) -> FaceTime {
        self.zones.face_time_at(zone, wall_now.get().as_datetime())
    }
}

pub(crate) fn system_timestamp(value: time::OffsetDateTime) -> Timestamp {
    myxstream_core::timestamp::Timestamp::new(value)
        .ok()
        .and_then(|value| Timestamp::new(value).ok())
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

#[derive(Clone, Debug, Default)]
pub(super) struct ZoneOffsets {
    pub(super) initial: i32,
    transitions: Vec<(i64, i32)>,
    future: Option<PosixTz>,
}

impl ZoneOffsets {
    pub(super) fn load(zone: Option<&str>) -> Option<Self> {
        let path = zone_path(zone, std::env::var_os("TZ"), std::env::var_os("TZDIR"))?;
        std::fs::read(path)
            .ok()
            .filter(|bytes| bytes.len() <= 1024 * 1024)
            .and_then(|bytes| parse_zone_offsets(&bytes))
    }

    pub(super) fn offset_at(&self, at: i64) -> i32 {
        if self
            .transitions
            .last()
            .is_none_or(|(transition, _)| at > *transition)
            && let Some(future) = &self.future
        {
            return future.offset_at(at);
        }
        let index = self
            .transitions
            .partition_point(|(transition, _)| *transition <= at);
        index
            .checked_sub(1)
            .and_then(|found| self.transitions.get(found))
            .map_or(self.initial, |(_, offset)| *offset)
    }
}

pub(super) fn zone_path(
    zone: Option<&str>,
    environment_tz: Option<std::ffi::OsString>,
    environment_tzdir: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    let selected = zone
        .map(str::to_owned)
        .or_else(|| environment_tz.and_then(|value| value.into_string().ok()));
    let Some(selected) = selected else {
        return Some(std::path::PathBuf::from("/etc/localtime"));
    };
    let selected = selected.strip_prefix(':').unwrap_or(&selected);
    if selected.is_empty() {
        return Some(std::path::PathBuf::from("/etc/localtime"));
    }
    let path = std::path::Path::new(selected);
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    if selected
        .split('/')
        .any(|part| part.is_empty() || part == "..")
    {
        return None;
    }
    let root = environment_tzdir
        .filter(|value| !value.is_empty())
        .map_or_else(
            || std::path::PathBuf::from("/usr/share/zoneinfo"),
            std::path::PathBuf::from,
        );
    Some(root.join(path))
}

#[derive(Clone, Debug)]
pub(super) struct PosixTz {
    standard_offset: i32,
    daylight: Option<PosixDaylight>,
}

#[derive(Clone, Debug)]
pub(super) struct PosixDaylight {
    offset: i32,
    start: PosixTransition,
    end: PosixTransition,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PosixTransition {
    day: PosixDay,
    seconds: i32,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum PosixDay {
    JulianNoLeap(u16),
    Julian(u16),
    MonthWeekday { month: u8, week: u8, weekday: u8 },
}

impl PosixTz {
    pub(super) fn offset_at(&self, at: i64) -> i32 {
        let Some(daylight) = &self.daylight else {
            return self.standard_offset;
        };
        let Some(year) = time::OffsetDateTime::from_unix_timestamp(at)
            .ok()
            .map(time::OffsetDateTime::year)
        else {
            return self.standard_offset;
        };
        let Some(start) = transition_unix(daylight.start, year, self.standard_offset) else {
            return self.standard_offset;
        };
        let Some(end) = transition_unix(daylight.end, year, daylight.offset) else {
            return self.standard_offset;
        };
        let daylight_active = if start < end {
            at >= start && at < end
        } else {
            at >= start || at < end
        };
        if daylight_active {
            daylight.offset
        } else {
            self.standard_offset
        }
    }
}

pub(super) fn transition_unix(rule: PosixTransition, year: i32, prior_offset: i32) -> Option<i64> {
    let ordinal = match rule.day {
        PosixDay::JulianNoLeap(day) => {
            let leap_adjust = u16::from(is_leap_year(year) && day >= 60);
            day.checked_add(leap_adjust)?
        }
        PosixDay::Julian(day) => day.checked_add(1)?,
        PosixDay::MonthWeekday {
            month,
            week,
            weekday,
        } => {
            let month = time::Month::try_from(month).ok()?;
            let first = time::Date::from_calendar_date(year, month, 1).ok()?;
            let first_weekday = (first.weekday().number_days_from_monday() + 1) % 7;
            let mut day = 1_u8
                .checked_add((weekday + 7 - first_weekday) % 7)?
                .checked_add(week.checked_sub(1)?.checked_mul(7)?)?;
            let days = month.length(year);
            if day > days {
                day = day.checked_sub(7)?;
            }
            time::Date::from_calendar_date(year, month, day)
                .ok()?
                .ordinal()
        }
    };
    let midnight = time::Date::from_ordinal_date(year, ordinal)
        .ok()?
        .midnight()
        .assume_utc()
        .unix_timestamp();
    midnight
        .checked_add(i64::from(rule.seconds))?
        .checked_sub(i64::from(prior_offset))
}

pub(super) const fn is_leap_year(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

pub(super) fn parse_zone_offsets(bytes: &[u8]) -> Option<ZoneOffsets> {
    fn be_u32(bytes: &[u8]) -> Option<usize> {
        Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize)
    }
    fn counts(bytes: &[u8], at: usize) -> Option<[usize; 6]> {
        let values = bytes.get(at + 20..at + 44)?;
        Some([
            be_u32(values.get(0..4)?)?,
            be_u32(values.get(4..8)?)?,
            be_u32(values.get(8..12)?)?,
            be_u32(values.get(12..16)?)?,
            be_u32(values.get(16..20)?)?,
            be_u32(values.get(20..24)?)?,
        ])
    }
    fn block_len(counts: [usize; 6], time_size: usize) -> Option<usize> {
        counts[3]
            .checked_mul(time_size)?
            .checked_add(counts[3])?
            .checked_add(counts[4].checked_mul(6)?)?
            .checked_add(counts[5])?
            .checked_add(counts[2].checked_mul(time_size.checked_add(4)?)?)?
            .checked_add(counts[1])?
            .checked_add(counts[0])
    }
    if bytes.get(..4)? != b"TZif" {
        return None;
    }
    let first = counts(bytes, 0)?;
    let version = *bytes.get(4)?;
    let (header, time_size, values) = if matches!(version, b'2'..=b'4') {
        let header = 44_usize.checked_add(block_len(first, 4)?)?;
        if bytes.get(header..header + 4)? != b"TZif" {
            return None;
        }
        (header, 8, counts(bytes, header)?)
    } else {
        (0, 4, first)
    };
    let time_count = values[3];
    let type_count = values[4];
    if type_count == 0 || time_count > 4096 || type_count > 256 {
        return None;
    }
    let data = header.checked_add(44)?;
    let times_end = data.checked_add(time_count.checked_mul(time_size)?)?;
    let indices_end = times_end.checked_add(time_count)?;
    let types_end = indices_end.checked_add(type_count.checked_mul(6)?)?;
    bytes.get(data..types_end)?;
    let offsets = (0..type_count)
        .map(|index| {
            let at = indices_end + index * 6;
            let raw: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
            Some(i32::from_be_bytes(raw))
        })
        .collect::<Option<Vec<_>>>()?;
    let initial = *offsets.first()?;
    let mut transitions = Vec::with_capacity(time_count);
    for index in 0..time_count {
        let at = data + index * time_size;
        let transition = if time_size == 8 {
            i64::from_be_bytes(bytes.get(at..at + 8)?.try_into().ok()?)
        } else {
            i64::from(i32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
        };
        let kind = usize::from(*bytes.get(times_end + index)?);
        transitions.push((transition, *offsets.get(kind)?));
    }
    let block_end = data.checked_add(block_len(values, time_size)?)?;
    let future = bytes.get(block_end..).and_then(parse_posix_footer);
    Some(ZoneOffsets {
        initial,
        transitions,
        future,
    })
}

pub(super) fn parse_posix_footer(bytes: &[u8]) -> Option<PosixTz> {
    let footer = std::str::from_utf8(bytes).ok()?;
    let footer = footer.strip_prefix('\n')?.strip_suffix('\n')?;
    parse_posix_tz(footer)
}

pub(super) fn parse_posix_tz(value: &str) -> Option<PosixTz> {
    let mut position = 0;
    parse_posix_name(value, &mut position)?;
    let standard_offset = parse_posix_offset(value, &mut position)?;
    if position == value.len() {
        return Some(PosixTz {
            standard_offset,
            daylight: None,
        });
    }
    parse_posix_name(value, &mut position)?;
    let daylight_offset = if value.as_bytes().get(position) == Some(&b',') {
        standard_offset.checked_add(3600)?
    } else {
        parse_posix_offset(value, &mut position)?
    };
    if value.as_bytes().get(position) != Some(&b',') {
        return None;
    }
    position = position.checked_add(1)?;
    let remaining = value.get(position..)?;
    let (start, end) = remaining.split_once(',')?;
    Some(PosixTz {
        standard_offset,
        daylight: Some(PosixDaylight {
            offset: daylight_offset,
            start: parse_posix_transition(start)?,
            end: parse_posix_transition(end)?,
        }),
    })
}

pub(super) fn parse_posix_name(value: &str, position: &mut usize) -> Option<()> {
    if value.as_bytes().get(*position) == Some(&b'<') {
        let tail = value.get(position.checked_add(1)?..)?;
        let close = tail.find('>')?;
        if close == 0 {
            return None;
        }
        *position = position.checked_add(close)?.checked_add(2)?;
        return Some(());
    }
    let length = value
        .get(*position..)?
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .count();
    if length < 3 {
        return None;
    }
    *position = position.checked_add(length)?;
    Some(())
}

pub(super) fn parse_posix_offset(value: &str, position: &mut usize) -> Option<i32> {
    let signed = parse_posix_hms(value, position)?;
    signed.checked_neg()
}

pub(super) fn parse_posix_hms(value: &str, position: &mut usize) -> Option<i32> {
    let sign = match value.as_bytes().get(*position) {
        Some(b'-') => {
            *position = position.checked_add(1)?;
            -1_i32
        }
        Some(b'+') => {
            *position = position.checked_add(1)?;
            1_i32
        }
        _ => 1_i32,
    };
    let hours = parse_posix_digits(value, position)?;
    let minutes = if value.as_bytes().get(*position) == Some(&b':') {
        *position = position.checked_add(1)?;
        parse_posix_digits(value, position)?
    } else {
        0
    };
    let seconds = if value.as_bytes().get(*position) == Some(&b':') {
        *position = position.checked_add(1)?;
        parse_posix_digits(value, position)?
    } else {
        0
    };
    if minutes > 59 || seconds > 59 {
        return None;
    }
    sign.checked_mul(
        hours
            .checked_mul(3600)?
            .checked_add(minutes.checked_mul(60)?)?
            .checked_add(seconds)?,
    )
}

pub(super) fn parse_posix_digits(value: &str, position: &mut usize) -> Option<i32> {
    let tail = value.get(*position..)?;
    let length = tail.bytes().take_while(u8::is_ascii_digit).count();
    if length == 0 {
        return None;
    }
    let end = position.checked_add(length)?;
    let parsed = value.get(*position..end)?.parse().ok()?;
    *position = end;
    Some(parsed)
}

pub(super) fn parse_posix_transition(value: &str) -> Option<PosixTransition> {
    let (day, seconds) = value
        .split_once('/')
        .map_or((value, None), |(day, time)| (day, Some(time)));
    let seconds = seconds.map_or(Some(7200), |time| {
        let mut position = 0;
        let parsed = parse_posix_hms(time, &mut position)?;
        (position == time.len()).then_some(parsed)
    })?;
    let day = if let Some(day) = day.strip_prefix('M') {
        let mut parts = day.split('.');
        let month = parts.next()?.parse().ok()?;
        let week = parts.next()?.parse().ok()?;
        let weekday = parts.next()?.parse().ok()?;
        if parts.next().is_some()
            || !(1..=12).contains(&month)
            || !(1..=5).contains(&week)
            || weekday > 6
        {
            return None;
        }
        PosixDay::MonthWeekday {
            month,
            week,
            weekday,
        }
    } else if let Some(day) = day.strip_prefix('J') {
        let day = day.parse().ok()?;
        if !(1..=365).contains(&day) {
            return None;
        }
        PosixDay::JulianNoLeap(day)
    } else {
        let day = day.parse().ok()?;
        if day > 365 {
            return None;
        }
        PosixDay::Julian(day)
    };
    Some(PosixTransition { day, seconds })
}
