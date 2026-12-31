use crate::State;
use std::time::{Duration, Instant};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Paused,
    PlayRequested,
    Unknown,
}

pub struct Sample {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub position: f64,
    pub signal: Signal,
}

fn normalized(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .case_fold()
        .collect()
}

impl Sample {
    pub fn track_ref(&self) -> String {
        if !self.track_id.is_empty() && self.track_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return self.track_id.clone();
        }
        // The web player can omit its track link. Keep this identity local to
        // the session and distinct from a playable Spotify track ID.
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut key = DefaultHasher::new();
        (normalized(&self.title), normalized(&self.artist)).hash(&mut key);
        format!("spotify-web-{:016x}", key.finish())
    }

    pub fn matches_request(&self, expected_id: &str, expected_title: &str) -> bool {
        if expected_id.is_empty() {
            return true;
        }
        if !self.track_id.is_empty() && self.track_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return self.track_id == expected_id;
        }
        let expected = normalized(expected_title);
        !expected.is_empty() && normalized(&self.title) == expected
    }

    fn same_track(&self, other: &Self) -> bool {
        self.track_id == other.track_id && self.title == other.title && self.artist == other.artist
    }
}

#[derive(Default)]
pub struct Tracker {
    previous: Option<(Sample, Instant)>,
    last_advance: Option<Instant>,
    advances: u8,
}

impl Tracker {
    /// One tracker per browser session. Only measured progress confirms playback.
    pub fn observe(&mut self, sample: Sample, now: Instant) -> Option<State> {
        if sample.title.is_empty() || !sample.position.is_finite() || sample.position < 0.0 {
            *self = Self::default();
            return None;
        }
        let signal = sample.signal;
        let step = self.previous.as_ref().and_then(|(previous, time)| {
            let elapsed = now.checked_duration_since(*time)?.as_secs_f64();
            let delta = sample.position - previous.position;
            (sample.same_track(previous) && (0.0..=elapsed + 1.5).contains(&delta)).then_some(delta)
        });
        self.previous = Some((sample, now));
        if signal == Signal::Paused || step.is_none() {
            self.advances = 0;
            self.last_advance = Some(now);
        } else if step.is_some_and(|delta| delta > 0.05) {
            self.advances = self.advances.saturating_add(1);
            self.last_advance = Some(now);
        } else if self
            .last_advance
            .is_some_and(|last| now.duration_since(last) > Duration::from_secs(3))
        {
            self.advances = 0;
            if signal == Signal::Unknown {
                return Some(State::Paused);
            }
        }
        let required = if signal == Signal::Unknown { 2 } else { 1 };
        Some(match signal {
            Signal::Paused => State::Paused,
            _ if self.advances >= required => State::Playing,
            _ => State::Buffering,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(position: f64) -> Sample {
        Sample {
            track_id: "spotify-web".into(),
            title: "Династия".into(),
            artist: "One".into(),
            position,
            signal: Signal::Unknown,
        }
    }

    #[test]
    fn missing_link_does_not_merge_consecutive_tracks() {
        let first = sample(0.0);
        let mut second = sample(0.0);
        second.title = first.title.to_uppercase();
        assert_eq!(first.track_ref(), second.track_ref());
        second.artist = "Two".into();
        assert_ne!(first.track_ref(), second.track_ref());
        second.artist = first.artist.clone();
        second.title = "Another".into();
        assert_ne!(first.track_ref(), second.track_ref());
        second.track_id = "Song1".into();
        assert_eq!(second.track_ref(), "Song1");
    }

    #[test]
    fn prefers_real_id_and_normalizes_the_fallback_title() {
        let mut row = sample(0.0);
        assert!(row.matches_request("Song1", "ДИНАСТИЯ"));
        row.title = "Cafe\u{301}\u{a0}Name".into();
        assert!(row.matches_request("Song1", "Café Name"));
        row.track_id = "OtherSong".into();
        assert!(!row.matches_request("Song1", "Café Name"));
        assert!(row.matches_request("OtherSong", "Different title"));
    }

    #[test]
    fn seek_track_change_and_pause_reset_the_evidence() {
        let mut tracker = Tracker::default();
        let start = Instant::now();
        for (millis, position, artist, expected) in [
            (0, 1.0, "One", State::Buffering),
            (500, 44.0, "One", State::Buffering),
            (1000, 44.0, "One", State::Buffering),
            (1500, 45.0, "Two", State::Buffering),
            (2000, 45.5, "Two", State::Buffering),
            (2500, 46.0, "Two", State::Playing),
            (6000, 46.0, "Two", State::Paused),
            (6500, 46.0, "Two", State::Paused),
            (7000, 46.5, "Two", State::Buffering),
            (7500, 47.0, "Two", State::Playing),
        ] {
            let mut row = sample(position);
            row.artist = artist.into();
            assert_eq!(
                tracker.observe(row, start + Duration::from_millis(millis)),
                Some(expected)
            );
        }
        let mut paused = sample(47.5);
        paused.signal = Signal::Paused;
        assert_eq!(
            tracker.observe(paused, start + Duration::from_secs(8)),
            Some(State::Paused)
        );
    }
}
