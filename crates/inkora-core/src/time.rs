use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// A position in the media file, in milliseconds from its start.
///
/// Stored as `t_ms` in the database. Never negative.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct MediaTime(u64);

impl MediaTime {
    pub const ZERO: Self = Self(0);

    pub const fn from_millis(ms: u64) -> Self {
        Self(ms)
    }

    /// Converts seconds (as reported by players and ffprobe) to a media time.
    /// Negative and NaN inputs clamp to zero.
    pub fn from_secs_f64(secs: f64) -> Self {
        if secs.is_nan() || secs <= 0.0 {
            Self::ZERO
        } else {
            Self((secs * 1000.0).round() as u64)
        }
    }

    pub const fn as_millis(self) -> u64 {
        self.0
    }

    pub fn as_secs_f64(self) -> f64 {
        self.0 as f64 / 1000.0
    }

    pub const fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl From<Duration> for MediaTime {
    fn from(d: Duration) -> Self {
        Self(u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

impl From<MediaTime> for Duration {
    fn from(t: MediaTime) -> Self {
        Duration::from_millis(t.0)
    }
}

/// `mm:ss` below one hour, `h:mm:ss` above. Milliseconds are dropped.
impl fmt::Display for MediaTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.0 / 1000;
        let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
        if h > 0 {
            write!(f, "{h}:{m:02}:{s:02}")
        } else {
            write!(f, "{m:02}:{s:02}")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid media time {0:?}: expected ss, mm:ss or h:mm:ss")]
pub struct ParseMediaTimeError(String);

/// Accepts `ss`, `mm:ss` and `h:mm:ss`, each optionally with `.mmm`.
impl FromStr for MediaTime {
    type Err = ParseMediaTimeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseMediaTimeError(s.to_owned());
        let (clock, frac) = match s.trim().split_once('.') {
            Some((clock, frac)) => (clock, Some(frac)),
            None => (s.trim(), None),
        };

        let parts: Vec<&str> = clock.split(':').collect();
        if parts.is_empty() || parts.len() > 3 {
            return Err(err());
        }
        let mut secs: u64 = 0;
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(err());
            }
            let value: u64 = part.parse().map_err(|_| err())?;
            // Every field after the first must be a proper 0..59 clock field.
            if i > 0 && value >= 60 {
                return Err(err());
            }
            secs = secs
                .checked_mul(60)
                .and_then(|v| v.checked_add(value))
                .ok_or_else(err)?;
        }

        let millis = match frac {
            None => 0,
            Some(f) if (1..=3).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()) => {
                // "5" -> 500, "05" -> 50, "005" -> 5
                f.parse::<u64>().map_err(|_| err())? * 10u64.pow(3 - f.len() as u32)
            }
            Some(_) => return Err(err()),
        };

        secs.checked_mul(1000)
            .and_then(|v| v.checked_add(millis))
            .map(Self)
            .ok_or_else(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_switches_to_hours() {
        assert_eq!(MediaTime::from_millis(0).to_string(), "00:00");
        assert_eq!(MediaTime::from_millis(522_999).to_string(), "08:42");
        assert_eq!(MediaTime::from_millis(3_723_000).to_string(), "1:02:03");
    }

    #[test]
    fn parses_clock_forms() {
        assert_eq!("42".parse(), Ok(MediaTime::from_millis(42_000)));
        assert_eq!("08:42".parse(), Ok(MediaTime::from_millis(522_000)));
        assert_eq!("1:02:03.5".parse(), Ok(MediaTime::from_millis(3_723_500)));
        assert_eq!("00:01.025".parse(), Ok(MediaTime::from_millis(1_025)));
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "",
            ":",
            "1:60",
            "1:2:3:4",
            "-1",
            "a:00",
            "00:00.1234",
            "1.x",
        ] {
            assert!(bad.parse::<MediaTime>().is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn display_round_trips_whole_seconds() {
        for ms in [0, 59_000, 60_000, 3_599_000, 3_600_000, 86_399_000] {
            let t = MediaTime::from_millis(ms);
            assert_eq!(t.to_string().parse(), Ok(t));
        }
    }

    #[test]
    fn from_secs_clamps() {
        assert_eq!(MediaTime::from_secs_f64(-3.0), MediaTime::ZERO);
        assert_eq!(MediaTime::from_secs_f64(f64::NAN), MediaTime::ZERO);
        assert_eq!(
            MediaTime::from_secs_f64(1.2345),
            MediaTime::from_millis(1_235)
        );
    }
}
