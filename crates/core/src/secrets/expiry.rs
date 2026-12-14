// When a secret's value stops working: a token that a provider issued for
// 90 days, a certificate, a password that must change. A version may carry
// an expiry, as seconds since 1970 in UTC. It is metadata, not the secret:
// the server keeps it in plain text next to the ciphertext, so lists, the
// console and agents see it without opening anything. An expiry never
// blocks a read or a run; ag only says, in `ag secrets list`, the console
// and before `ag secrets run`, which values expired or expire soon.
//
// A person or agent gives it as a date ("2027-03-01", or an RFC 3339 time
// with an offset) or as a time from now ("90d", "12w", "1y", "36h", or a
// bare number of days). A time from now is resolved when it is written.

use super::stamp;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const DAY: i64 = 86_400;

// A value that expires within this many days is shown as expiring soon.
pub const SOON_DAYS: i64 = 14;

// The latest expiry ag takes: the year 9999.
const LATEST: i64 = 253_402_300_799;

// How a person or an agent asks for an expiry, on the command line, over
// the API or through MCP. At most one of the four is given.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpiryInput {
    // Seconds since 1970 in UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    // A date, "2027-03-01" (the start of that day, UTC), or an RFC 3339
    // time such as "2027-03-01T12:00:00+03:00".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    // A time from now: "90d", "12w", "1y", "36h", or a number of days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<String>,
    // The value does not expire: clears an expiry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub never: bool,
}

impl ExpiryInput {
    pub fn is_empty(&self) -> bool {
        self.expires_at.is_none()
            && self.expires.is_none()
            && self.expires_in.is_none()
            && !self.never
    }

    // The expiry this input asks for: Some(at), or None for no expiry.
    pub fn resolve(&self, now: i64) -> Result<Option<i64>> {
        let given = [
            self.expires_at.is_some(),
            self.expires.is_some(),
            self.expires_in.is_some(),
            self.never,
        ]
        .iter()
        .filter(|g| **g)
        .count();
        if given > 1 {
            return Err(Error::invalid(
                "give one of expires_at, expires, expires_in and never",
            ));
        }
        if self.never {
            return Ok(None);
        }
        if let Some(at) = self.expires_at {
            return check(at).map(Some);
        }
        if let Some(text) = &self.expires {
            return parse_date(text).map(Some);
        }
        if let Some(text) = &self.expires_in {
            return parse_in(text, now).map(Some);
        }
        Ok(None)
    }
}

fn check(at: i64) -> Result<i64> {
    if at <= 0 || at > LATEST {
        return Err(Error::invalid(format!(
            "an expiry must fall between 1970 and the year 9999, not {at}"
        )));
    }
    Ok(at)
}

// A date (the start of that day, UTC) or an RFC 3339 time, as seconds.
pub fn parse_date(text: &str) -> Result<i64> {
    let text = text.trim();
    let at = stamp::epoch(text).ok_or_else(|| {
        Error::invalid(format!(
            "{text:?} is not a date: use 2027-03-01, or a time such as 2027-03-01T12:00:00Z"
        ))
    })?;
    check(at)
}

// A time from now: a number and a unit, h, d, w or y (365 days). A bare
// number is days.
pub fn parse_in(text: &str, now: i64) -> Result<i64> {
    let text = text.trim();
    let bad = || {
        Error::invalid(format!(
            "{text:?} is not a time from now: use a number of days (90), or 90d, 12w, 1y or 36h"
        ))
    };
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &text[digits.len()..];
    let count: i64 = digits.parse().map_err(|_| bad())?;
    let size = match unit.to_ascii_lowercase().as_str() {
        "" | "d" | "day" | "days" => DAY,
        "h" | "hour" | "hours" => 3600,
        "w" | "week" | "weeks" => 7 * DAY,
        "y" | "year" | "years" => 365 * DAY,
        _ => return Err(bad()),
    };
    if count <= 0 {
        return Err(Error::invalid(format!(
            "{text:?}: a time from now must be more than zero"
        )));
    }
    let at = count
        .checked_mul(size)
        .and_then(|span| now.checked_add(span))
        .ok_or_else(bad)?;
    check(at)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Expired,
    Soon,
    Later,
}

impl State {
    pub fn of(at: i64, now: i64) -> State {
        if at <= now {
            State::Expired
        } else if at - now <= SOON_DAYS * DAY {
            State::Soon
        } else {
            State::Later
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            State::Expired => "expired",
            State::Soon => "soon",
            State::Later => "later",
        }
    }
}

// "2027-03-01", or "2027-03-01 12:00 UTC" when it is not the start of a day.
pub fn date(at: i64) -> String {
    let (y, m, d) = stamp::civil_from_days(at.div_euclid(DAY));
    let rest = at.rem_euclid(DAY);
    if rest == 0 {
        format!("{y:04}-{m:02}-{d:02}")
    } else {
        format!(
            "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
            rest / 3600,
            rest % 3600 / 60
        )
    }
}

// The RFC 3339 form, for the API and MCP: "2027-03-01T00:00:00Z".
pub fn iso(at: i64) -> String {
    let (y, m, d) = stamp::civil_from_days(at.div_euclid(DAY));
    let rest = at.rem_euclid(DAY);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

// "in 77 days", "in 5 hours", "3 days ago".
pub fn distance(at: i64, now: i64) -> String {
    let (span, ahead) = if at > now {
        (at - now, true)
    } else {
        (now - at, false)
    };
    // Rounded to the nearest day, so a date set "in 30 days" reads
    // as 30 days a moment later.
    let days = (span + DAY / 2) / DAY;
    let hours = span / 3600;
    let amount = match (days, hours) {
        (1, _) => "1 day".to_string(),
        (d, _) if d > 1 => format!("{d} days"),
        (_, 1) => "1 hour".to_string(),
        (_, h) if h > 1 => format!("{h} hours"),
        _ => "less than an hour".to_string(),
    };
    if ahead {
        format!("in {amount}")
    } else {
        format!("{amount} ago")
    }
}

// One phrase for a list line: "expires 2027-03-01 (in 77 days)",
// "expires 2026-12-20 (in 6 days, soon)", "EXPIRED 2026-12-01 (13 days ago)".
pub fn describe(at: i64, now: i64) -> String {
    match State::of(at, now) {
        State::Expired => format!("EXPIRED {} ({})", date(at), distance(at, now)),
        State::Soon => format!("expires {} ({}, soon)", date(at), distance(at, now)),
        State::Later => format!("expires {} ({})", date(at), distance(at, now)),
    }
}

// A note for a run, or None while the value is good for a while.
pub fn note(name: &str, layer: &str, at: i64, now: i64) -> Option<String> {
    match State::of(at, now) {
        State::Expired => Some(format!(
            "{name} ({layer}) expired on {} ({}): set a new value with `ag secrets set {name}`",
            date(at),
            distance(at, now)
        )),
        State::Soon => Some(format!(
            "{name} ({layer}) expires on {} ({})",
            date(at),
            distance(at, now)
        )),
        State::Later => None,
    }
}

// The machine's copy of the vault keeps a version's expiry next to it, in
// a file named after the version with `.expires` added.
pub fn sidecar(version: &Path) -> PathBuf {
    let mut name = version.as_os_str().to_owned();
    name.push(".expires");
    PathBuf::from(name)
}

pub fn read_sidecar(version: &Path) -> Option<i64> {
    std::fs::read_to_string(sidecar(version))
        .ok()
        .and_then(|t| t.trim().parse().ok())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-14T00:00:00Z
    const NOW: i64 = 1_797_206_400;

    #[test]
    fn a_date_is_the_start_of_that_day_in_utc() {
        assert_eq!(parse_date("2026-12-14").unwrap(), NOW);
        assert_eq!(parse_date(" 2026-12-14 ").unwrap(), NOW);
        assert_eq!(parse_date("2026-12-14T03:00:00+03:00").unwrap(), NOW);
        assert_eq!(parse_date("2026-12-14T00:00:00Z").unwrap(), NOW);
        assert!(parse_date("next week").is_err());
        assert!(parse_date("2026-02-30").is_err());
        assert!(parse_date("1969-12-31").is_err());
    }

    #[test]
    fn a_time_from_now_takes_days_weeks_years_and_hours() {
        assert_eq!(parse_in("30", NOW).unwrap(), NOW + 30 * DAY);
        assert_eq!(parse_in("90d", NOW).unwrap(), NOW + 90 * DAY);
        assert!(parse_in("90 days", NOW).is_err());
        assert_eq!(parse_in("90days", NOW).unwrap(), NOW + 90 * DAY);
        assert_eq!(parse_in("12w", NOW).unwrap(), NOW + 84 * DAY);
        assert_eq!(parse_in("1y", NOW).unwrap(), NOW + 365 * DAY);
        assert_eq!(parse_in("36h", NOW).unwrap(), NOW + 36 * 3600);
        assert_eq!(parse_in("2W", NOW).unwrap(), NOW + 14 * DAY);
        for bad in ["", "d", "0", "-5", "5m", "1.5d", "99999999999999y"] {
            assert!(parse_in(bad, NOW).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_input_gives_one_way_at_most() {
        let input = ExpiryInput {
            expires_in: Some("30d".into()),
            ..Default::default()
        };
        assert_eq!(input.resolve(NOW).unwrap(), Some(NOW + 30 * DAY));
        let never = ExpiryInput {
            never: true,
            ..Default::default()
        };
        assert_eq!(never.resolve(NOW).unwrap(), None);
        assert!(ExpiryInput::default().is_empty());
        assert!(!never.is_empty());
        let both = ExpiryInput {
            expires: Some("2027-01-01".into()),
            expires_in: Some("30d".into()),
            ..Default::default()
        };
        assert!(both.resolve(NOW).is_err());
        let at = ExpiryInput {
            expires_at: Some(-1),
            ..Default::default()
        };
        assert!(at.resolve(NOW).is_err());
    }

    #[test]
    fn states_and_words_follow_the_time_left() {
        assert_eq!(State::of(NOW, NOW), State::Expired);
        assert_eq!(State::of(NOW + 14 * DAY, NOW), State::Soon);
        assert_eq!(State::of(NOW + 15 * DAY, NOW), State::Later);
        assert_eq!(
            describe(NOW + 77 * DAY, NOW),
            "expires 2027-03-01 (in 77 days)"
        );
        assert_eq!(
            describe(NOW + 6 * DAY + 12 * 3600, NOW),
            "expires 2026-12-20 12:00 UTC (in 7 days, soon)"
        );
        assert_eq!(
            describe(NOW - 13 * DAY, NOW),
            "EXPIRED 2026-12-01 (13 days ago)"
        );
        assert_eq!(distance(NOW + 1800, NOW), "in less than an hour");
        assert_eq!(distance(NOW + 30 * DAY - 5, NOW), "in 30 days");
        assert_eq!(distance(NOW + 20 * 3600, NOW), "in 1 day");
        assert_eq!(distance(NOW + 5 * 3600, NOW), "in 5 hours");
        assert_eq!(distance(NOW - 3600, NOW), "1 hour ago");
        assert_eq!(iso(NOW + 90), "2026-12-14T00:01:30Z");
        assert!(note("A", "base", NOW + 30 * DAY, NOW).is_none());
        assert!(
            note("A", "base", NOW - DAY, NOW)
                .unwrap()
                .starts_with("A (base) expired on 2026-12-13 (1 day ago)")
        );
    }

    #[test]
    fn a_sidecar_sits_next_to_its_version() {
        let dir =
            std::env::temp_dir().join(format!("ag-expiry-test-{}", crate::fs_util::unique_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        let version = dir.join("20261214T000000.000Z-max.value.age");
        assert_eq!(
            sidecar(&version),
            dir.join("20261214T000000.000Z-max.value.age.expires")
        );
        assert_eq!(read_sidecar(&version), None);
        std::fs::write(sidecar(&version), format!("{NOW}\n")).unwrap();
        assert_eq!(read_sidecar(&version), Some(NOW));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
