//! One minute of completed ticks per independent server loop.
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct TickStats(Mutex<VecDeque<(Instant, Duration)>>);

impl TickStats {
    /// Count actual completions in a test window, including time spent stalled.
    #[cfg(test)]
    pub(crate) fn completions(&self, start: Instant, end: Instant) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).iter()
            .filter(|(at, _)| *at > start && *at <= end)
            .count()
    }

    pub fn record(&self, start: Instant) {
        self.push(start, Instant::now());
    }

    fn push(&self, start: Instant, end: Instant) {
        let mut samples = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if samples.len() == 1201 {
            samples.pop_front();
        }
        samples.push_back((end, end.duration_since(start)));
    }

    pub fn summary(&self) -> String {
        self.summary_at(Instant::now())
    }

    fn summary_at(&self, now: Instant) -> String {
        let samples = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut recent = samples
            .iter()
            .rev()
            .take_while(|(end, _)| now.saturating_duration_since(*end) <= Duration::from_secs(60));
        let Some(&(last, _)) = recent.next() else {
            return "no recent ticks".into();
        };
        let mut first = last;
        let mut times = Vec::with_capacity(samples.len());
        for &(end, _) in recent {
            first = end;
        }
        if first == last {
            return "warming up".into();
        }
        for &(_, elapsed) in samples.iter().rev().take_while(|(end, _)| *end > first) {
            times.push(elapsed);
        }
        drop(samples);
        // Count intervals between completions. Include a stalled current tick.
        let until = if now.saturating_duration_since(last) > Duration::from_millis(100) {
            now
        } else {
            last
        };
        let tps = (times.len() as f64 / until.duration_since(first).as_secs_f64()).min(20.0);
        let index = (times.len() * 95).div_ceil(100) - 1;
        let p95 = times.select_nth_unstable(index).1.as_secs_f64() * 1000.0;
        format!("{tps:.1} TPS, p95 {p95:.2} ms")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_intervals_cost_and_stalls() {
        let stats = TickStats::default();
        let base = Instant::now();
        assert_eq!(stats.summary_at(base), "no recent ticks");
        for n in 0..=20 {
            let start = base + Duration::from_millis(n * 50);
            stats.push(start, start + Duration::from_millis(4));
        }
        let last = base + Duration::from_millis(1004);
        assert_eq!(stats.summary_at(last), "20.0 TPS, p95 4.00 ms");
        assert!(
            stats
                .summary_at(last + Duration::from_secs(1))
                .starts_with("10.0 TPS")
        );
        assert_eq!(
            stats.summary_at(last + Duration::from_secs(61)),
            "no recent ticks"
        );
    }
}
