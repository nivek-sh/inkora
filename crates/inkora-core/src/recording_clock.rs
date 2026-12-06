use std::time::{Duration, Instant};

use crate::MediaTime;

/// Maps wall-clock instants to positions in a recording that can be paused.
///
/// Time spent paused is not written to the file, so a note typed during a
/// recording must subtract every pause that came before it. Notes typed while
/// paused land on the frame where the recording stopped.
#[derive(Debug, Clone)]
pub struct RecordingClock {
    started: Instant,
    paused_total: Duration,
    paused_since: Option<Instant>,
}

impl RecordingClock {
    /// Call when the output reports that recording actually started.
    pub fn start_at(started: Instant) -> Self {
        Self {
            started,
            paused_total: Duration::ZERO,
            paused_since: None,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused_since.is_some()
    }

    pub fn pause_at(&mut self, at: Instant) {
        if self.paused_since.is_none() {
            self.paused_since = Some(at);
        }
    }

    pub fn resume_at(&mut self, at: Instant) {
        if let Some(since) = self.paused_since.take() {
            self.paused_total += at.saturating_duration_since(since);
        }
    }

    /// Position in the recorded file that corresponds to `at`.
    pub fn media_time_at(&self, at: Instant) -> MediaTime {
        // While paused, time stands still at the pause point.
        let at = self.paused_since.map_or(at, |since| at.min(since));
        let elapsed = at.saturating_duration_since(self.started);
        MediaTime::from(elapsed.saturating_sub(self.paused_total))
    }

    pub fn now(&self) -> MediaTime {
        self.media_time_at(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn pauses_are_excluded() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start_at(t0);
        assert_eq!(clock.media_time_at(t0 + ms(4_000)).as_millis(), 4_000);

        clock.pause_at(t0 + ms(5_000));
        // Typing during the pause anchors to the pause point.
        assert_eq!(clock.media_time_at(t0 + ms(7_000)).as_millis(), 5_000);

        clock.resume_at(t0 + ms(8_000));
        assert_eq!(clock.media_time_at(t0 + ms(10_000)).as_millis(), 7_000);

        clock.pause_at(t0 + ms(11_000));
        clock.resume_at(t0 + ms(12_500));
        assert_eq!(clock.media_time_at(t0 + ms(13_000)).as_millis(), 8_500);
    }

    #[test]
    fn double_pause_and_resume_are_ignored() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start_at(t0);
        clock.pause_at(t0 + ms(1_000));
        clock.pause_at(t0 + ms(2_000));
        clock.resume_at(t0 + ms(3_000));
        clock.resume_at(t0 + ms(9_000));
        assert_eq!(clock.media_time_at(t0 + ms(4_000)).as_millis(), 2_000);
    }
}
