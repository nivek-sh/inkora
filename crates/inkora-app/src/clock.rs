use std::time::{Duration, Instant};

use inkora_core::MediaTime;

/// Stand-in for the media player's position until spike S1 picks a player.
///
/// It behaves like a player's clock: it runs, pauses and seeks, and notes are
/// stamped with its position.
#[derive(Debug, Clone)]
pub struct PlaybackClock {
    base: MediaTime,
    running_since: Option<Instant>,
}

impl PlaybackClock {
    pub fn new() -> Self {
        Self {
            base: MediaTime::ZERO,
            running_since: None,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.running_since.is_some()
    }

    pub fn position(&self) -> MediaTime {
        self.position_at(Instant::now())
    }

    fn position_at(&self, now: Instant) -> MediaTime {
        match self.running_since {
            Some(since) => {
                let elapsed = MediaTime::from(now.saturating_duration_since(since));
                MediaTime::from_millis(self.base.as_millis() + elapsed.as_millis())
            }
            None => self.base,
        }
    }

    pub fn play(&mut self) {
        if self.running_since.is_none() {
            self.running_since = Some(Instant::now());
        }
    }

    pub fn pause(&mut self) {
        self.base = self.position();
        self.running_since = None;
    }

    pub fn toggle(&mut self) {
        if self.is_playing() {
            self.pause()
        } else {
            self.play()
        }
    }

    pub fn seek(&mut self, t: MediaTime) {
        self.base = t;
        if self.running_since.is_some() {
            self.running_since = Some(Instant::now());
        }
    }

    pub fn skip(&mut self, delta_ms: i64) {
        let now = self.position().as_millis() as i64;
        self.seek(MediaTime::from_millis(
            now.saturating_add(delta_ms).max(0) as u64
        ));
    }
}

impl Default for PlaybackClock {
    fn default() -> Self {
        Self::new()
    }
}

/// How often the UI redraws the position while playing.
pub const TICK: Duration = Duration::from_millis(250);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_clock_holds_position() {
        let mut c = PlaybackClock::new();
        c.seek(MediaTime::from_millis(5_000));
        assert_eq!(c.position(), MediaTime::from_millis(5_000));
    }

    #[test]
    fn running_clock_advances_from_base() {
        let mut c = PlaybackClock::new();
        c.seek(MediaTime::from_millis(1_000));
        c.play();
        let since = c.running_since.unwrap();
        let later = since + Duration::from_millis(1_500);
        assert_eq!(c.position_at(later), MediaTime::from_millis(2_500));
    }

    #[test]
    fn skip_back_clamps_at_zero() {
        let mut c = PlaybackClock::new();
        c.seek(MediaTime::from_millis(2_000));
        c.skip(-10_000);
        assert_eq!(c.position(), MediaTime::ZERO);
    }
}
