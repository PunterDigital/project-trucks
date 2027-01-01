//! Dates and times, on top of the `time` crate (#7800).
//!
//! The app stores dates as text, and SQLite compares and sorts them as text. So how a date is
//! written is part of the database format: [`UtcTime`] writes it exactly as every version so far
//! has (`2026-05-01T12:00:00+00:00`, with 3, 6 or 9 decimals only when they're needed). Don't bind
//! `time`'s own types in a query: sqlx would write them as `…Z`, which sorts differently.
//! `tests/saved_dates.rs` checks this against a database from v0.15.0.

use std::fmt;
use std::ops::{Add, Sub};
use std::str::FromStr;

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::{Database, Decode, Encode, Sqlite, Type};
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

/// A moment, in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct UtcTime(PrimitiveDateTime);

/// A date and time without a time zone: the game's own clock, and the wall clock (UTC) the
/// telemetry code counts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClockTime(PrimitiveDateTime);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a date and time: {0:?}")]
pub struct InvalidDate(String);

impl UtcTime {
    pub fn now() -> Self {
        let now = OffsetDateTime::now_utc();
        Self(PrimitiveDateTime::new(now.date(), now.time()))
    }

    /// `None` when there is no such date or time.
    pub fn new(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Self> {
        ClockTime::new(year, month, day, hour, minute, second).map(ClockTime::and_utc)
    }

    /// The calendar day somewhere `offset` from UTC.
    pub fn date_at(self, offset: UtcOffset) -> Date {
        self.0.assume_utc().to_offset(offset).date()
    }

    /// 00:00 on `date` somewhere `offset` from UTC.
    pub fn midnight_at(offset: UtcOffset, date: Date) -> Self {
        let utc = date
            .midnight()
            .assume_offset(offset)
            .to_offset(UtcOffset::UTC);
        Self(PrimitiveDateTime::new(utc.date(), utc.time()))
    }

    /// The same moment as a [`ClockTime`].
    pub fn clock(self) -> ClockTime {
        ClockTime(self.0)
    }
}

impl ClockTime {
    /// `None` when there is no such date or time.
    pub fn new(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Self> {
        let date = Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()?;
        let time = Time::from_hms(hour, minute, second).ok()?;
        Some(Self(PrimitiveDateTime::new(date, time)))
    }

    /// This clock read as UTC.
    pub fn and_utc(self) -> UtcTime {
        UtcTime(self.0)
    }

    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).map(Self)
    }
}

/// Today's date on this PC's clock, as `2026-05-01`. UTC if Windows won't tell the time zone.
pub fn local_today() -> String {
    OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .date()
        .to_string()
}

/// `2026-05-01T12:00:00`, with `.123`, `.123456` or `.123456789` behind it when it isn't a whole
/// second, millisecond or microsecond. Years outside 0–9999 get a sign.
fn write(f: &mut fmt::Formatter<'_>, at: PrimitiveDateTime) -> fmt::Result {
    let year = at.year();
    if (0..=9999).contains(&year) {
        write!(f, "{year:04}")?;
    } else {
        write!(f, "{year:+05}")?;
    }
    write!(
        f,
        "-{:02}-{:02}T{:02}:{:02}:{:02}",
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )?;
    match at.nanosecond() {
        0 => Ok(()),
        ns if ns % 1_000_000 == 0 => write!(f, ".{:03}", ns / 1_000_000),
        ns if ns % 1_000 == 0 => write!(f, ".{:06}", ns / 1_000),
        ns => write!(f, ".{ns:09}"),
    }
}

/// As the database, the CSV and the Hub have it: `2026-05-01T12:00:00+00:00`.
impl fmt::Display for UtcTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write(f, self.0)?;
        f.write_str("+00:00")
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write(f, self.0)
    }
}

/// Reads `2026-05-01T12:00:00.123+02:00` and its shorter forms: a space for the `T`, no seconds,
/// no decimals, `Z` or nothing for the offset. Returns the date and time as written, and the offset.
fn read(text: &str) -> Option<(PrimitiveDateTime, Option<Duration>)> {
    // The first character may be the sign of the year.
    let split = text.find(['T', 't', ' '])?;
    let (date, rest) = (&text[..split], &text[split + 1..]);

    let (sign, date) = match date.as_bytes().first()? {
        b'-' => (-1, &date[1..]),
        b'+' => (1, &date[1..]),
        _ => (1, date),
    };
    let mut parts = date.split('-');
    let year = sign * number(parts.next()?)?;
    let month = u8::try_from(number(parts.next()?)?).ok()?;
    let day = u8::try_from(number(parts.next()?)?).ok()?;
    if parts.next().is_some() {
        return None;
    }
    let date = Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()?;

    let (clock, offset) = match rest.find(['Z', 'z', '+', '-']) {
        None => (rest, None),
        Some(at) if matches!(&rest[at..], "Z" | "z") => (&rest[..at], Some(Duration::ZERO)),
        Some(at) => (&rest[..at], Some(read_offset(&rest[at..])?)),
    };
    let (clock, decimals) = match clock.split_once('.') {
        Some((clock, decimals)) => (clock, Some(decimals)),
        None => (clock, None),
    };
    let mut parts = clock.split(':');
    let hour = u8::try_from(number(parts.next()?)?).ok()?;
    let minute = u8::try_from(number(parts.next()?)?).ok()?;
    let second = match parts.next() {
        Some(second) => u8::try_from(number(second)?).ok()?,
        None if decimals.is_some() => return None,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let time = Time::from_hms_nano(hour, minute, second, nanoseconds(decimals)?).ok()?;
    Some((PrimitiveDateTime::new(date, time), offset))
}

fn number(digits: &str) -> Option<i32> {
    // `parse` alone would also take a sign.
    if digits.bytes().all(|b| b.is_ascii_digit()) {
        digits.parse().ok()
    } else {
        None
    }
}

/// The digits behind the dot as nanoseconds; anything finer is dropped.
fn nanoseconds(decimals: Option<&str>) -> Option<u32> {
    let Some(decimals) = decimals else {
        return Some(0);
    };
    if decimals.is_empty() || !decimals.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    format!("{:0<9}", &decimals[..decimals.len().min(9)])
        .parse()
        .ok()
}

/// `+02:00`, `-05:30` or `+0200`.
fn read_offset(text: &str) -> Option<Duration> {
    let (sign, digits) = text.split_at(1);
    let digits = digits.replacen(':', "", 1);
    if digits.len() != 4 {
        return None;
    }
    let (hours, minutes) = (number(digits.get(..2)?)?, number(digits.get(2..)?)?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    let offset = Duration::minutes(i64::from(hours * 60 + minutes));
    Some(if sign == "-" { -offset } else { offset })
}

/// No offset counts as UTC.
impl FromStr for UtcTime {
    type Err = InvalidDate;

    fn from_str(text: &str) -> Result<Self, InvalidDate> {
        read(text)
            .and_then(|(at, offset)| at.checked_sub(offset.unwrap_or(Duration::ZERO)))
            .map(Self)
            .ok_or_else(|| InvalidDate(text.to_owned()))
    }
}

impl FromStr for ClockTime {
    type Err = InvalidDate;

    fn from_str(text: &str) -> Result<Self, InvalidDate> {
        match read(text) {
            Some((at, None)) => Ok(Self(at)),
            _ => Err(InvalidDate(text.to_owned())),
        }
    }
}

/// For the app's own pages: `2026-05-01T12:00:00Z`.
impl Serialize for UtcTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{}Z", self.clock()))
    }
}

impl Serialize for ClockTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for UtcTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

impl<'de> Deserialize<'de> for ClockTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

impl Type<Sqlite> for UtcTime {
    fn type_info() -> <Sqlite as Database>::TypeInfo {
        <String as Type<Sqlite>>::type_info()
    }

    fn compatible(ty: &<Sqlite as Database>::TypeInfo) -> bool {
        <String as Type<Sqlite>>::compatible(ty)
    }
}

impl Encode<'_, Sqlite> for UtcTime {
    fn encode_by_ref(
        &self,
        buf: &mut <Sqlite as Database>::ArgumentBuffer,
    ) -> Result<IsNull, BoxDynError> {
        Encode::<Sqlite>::encode(self.to_string(), buf)
    }
}

impl<'r> Decode<'r, Sqlite> for UtcTime {
    fn decode(value: <Sqlite as Database>::ValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(<String as Decode<Sqlite>>::decode(value)?.parse()?)
    }
}

impl Add<Duration> for UtcTime {
    type Output = Self;
    fn add(self, duration: Duration) -> Self {
        Self(self.0 + duration)
    }
}

impl Add<std::time::Duration> for UtcTime {
    type Output = Self;
    fn add(self, duration: std::time::Duration) -> Self {
        Self(self.0 + duration)
    }
}

impl Sub<Duration> for UtcTime {
    type Output = Self;
    fn sub(self, duration: Duration) -> Self {
        Self(self.0 - duration)
    }
}

impl Sub for UtcTime {
    type Output = Duration;
    fn sub(self, earlier: Self) -> Duration {
        self.0 - earlier.0
    }
}

impl Add<Duration> for ClockTime {
    type Output = Self;
    fn add(self, duration: Duration) -> Self {
        Self(self.0 + duration)
    }
}

impl Sub for ClockTime {
    type Output = Duration;
    fn sub(self, earlier: Self) -> Duration {
        self.0 - earlier.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_the_decimals_it_needs() {
        for (text, written) in [
            ("2026-05-01T12:00:00.000Z", "2026-05-01T12:00:00+00:00"),
            ("2026-05-01T12:00:00.5Z", "2026-05-01T12:00:00.500+00:00"),
            (
                "2026-05-01T12:00:00.0001Z",
                "2026-05-01T12:00:00.000100+00:00",
            ),
            (
                "2026-05-01T12:00:00.1234567Z",
                "2026-05-01T12:00:00.123456700+00:00",
            ),
            ("0202-05-01T12:00:00Z", "0202-05-01T12:00:00+00:00"),
            ("+020266-05-01T12:00:00Z", "+20266-05-01T12:00:00+00:00"),
            ("2026-01-01T00:30:00+02:00", "2025-12-31T22:30:00+00:00"),
        ] {
            let at: UtcTime = text.parse().unwrap();
            assert_eq!(at.to_string(), written);
            assert_eq!(written.parse::<UtcTime>().unwrap(), at);
        }
    }

    #[test]
    fn refuses_what_is_not_a_date() {
        for text in [
            "",
            "T",
            "2026-05-01",
            "2026-02-29T12:00:00Z",
            "2026-13-01T12:00:00Z",
            "2026-05-01T24:00:00Z",
            "2026-05-01T12:00:00.Z",
            "2026-05-01T12Z",
            "2026-05-01T12:00:00+2",
            "2026-05-01T12:00:00+25:00",
            "2026-05-01T12:00:00Zulu",
            "2026-05-01T12:00:00+aé1",
            "2026-05-01T+1:00:00Z",
            "99999999999-05-01T12:00:00Z",
            "999999-12-31T23:59:59-23:59",
        ] {
            assert!(text.parse::<UtcTime>().is_err(), "{text}");
        }
        // The game's clock has no time zone.
        assert!("2026-05-01T12:00:00Z".parse::<ClockTime>().is_err());
    }

    #[test]
    fn days_follow_the_offset() {
        let at = UtcTime::new(2026, 4, 30, 23, 30, 0).unwrap();
        let plus_two = UtcOffset::from_hms(2, 0, 0).unwrap();
        let day = at.date_at(plus_two);
        assert_eq!(day.to_string(), "2026-05-01");
        assert_eq!(
            UtcTime::midnight_at(plus_two, day),
            UtcTime::new(2026, 4, 30, 22, 0, 0).unwrap()
        );
    }
}
