//! Pauses between Max quality songs. Tidal has suspended accounts that pull
//! hi-res streams back to back, so Tidepool spaces out its stream requests:
//! one at a time, a random wait between them, and a longer break every so
//! many songs. Shared by every download, whatever `threads_count` is.

use std::sync::Mutex;
use std::time::Duration;

use ring::rand::SecureRandom;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pacing {
    /// Wait between two songs, in milliseconds (random in this range).
    pub gap_ms: (u64, u64),
    /// A longer break after this many songs (0: never).
    pub break_every: u32,
    pub break_secs: u64,
}

impl Pacing {
    pub fn from_setting(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" => None,
            "short" => Some(Self { gap_ms: (2000, 5000), break_every: 0, break_secs: 0 }),
            "long" => Some(Self { gap_ms: (8000, 15000), break_every: 20, break_secs: 120 }),
            _ => Some(Self { gap_ms: (3000, 8000), break_every: 30, break_secs: 60 }),
        }
    }
}

struct Turns {
    next: Option<Instant>,
    count: u32,
}

static TURNS: Mutex<Turns> = Mutex::new(Turns { next: None, count: 0 });

fn random_between(lo: u64, hi: u64) -> u64 {
    if hi <= lo {
        return lo;
    }
    let mut b = [0u8; 8];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    lo + u64::from_le_bytes(b) % (hi - lo + 1)
}

/// Wait for this song's turn. `on_break(seconds, songs)` is called when this
/// song waits out a long break, so the console can say why it's quiet.
pub async fn wait_turn(p: Pacing, mut on_break: impl FnMut(u64, u32)) {
    let (at, broke) = {
        let mut t = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        // After a quiet spell (no Max downloads for a while) start fresh.
        if t.next.is_some_and(|n| now.duration_since(n) > Duration::from_secs(10 * 60)) {
            t.count = 0;
        }
        let mut at = t.next.filter(|n| *n > now).unwrap_or(now);
        t.count += 1;
        let mut broke = None;
        if p.break_every > 0 && t.count > 1 && (t.count - 1) % p.break_every == 0 {
            at += Duration::from_secs(p.break_secs);
            broke = Some(t.count - 1);
        }
        t.next = Some(at + Duration::from_millis(random_between(p.gap_ms.0, p.gap_ms.1)));
        (at, broke)
    };
    if let Some(n) = broke {
        on_break(p.break_secs, n);
    }
    tokio::time::sleep_until(at).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(Pacing::from_setting("off"), None);
        assert_eq!(Pacing::from_setting("normal").unwrap().break_every, 30);
        assert_eq!(Pacing::from_setting("whatever"), Pacing::from_setting("normal"));
        assert_eq!(Pacing::from_setting("long").unwrap().gap_ms, (8000, 15000));
    }

    #[test]
    fn random_in_range() {
        for _ in 0..100 {
            let r = random_between(3000, 8000);
            assert!((3000..=8000).contains(&r));
        }
        assert_eq!(random_between(5, 5), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn songs_are_spaced_and_break() {
        let p = Pacing { gap_ms: (1000, 1000), break_every: 3, break_secs: 60 };
        let start = Instant::now();
        let mut breaks = Vec::new();
        for _ in 0..4 {
            wait_turn(p, |s, n| breaks.push((s, n))).await;
        }
        // 0, 1, 2, then 3 + 60 s break
        assert_eq!(Instant::now().duration_since(start).as_secs(), 63);
        assert_eq!(breaks, vec![(60, 3)]);
    }
}
