//! How long the attention outbox waits before trying a device again after a `retry` answer
//! (#475): doubling from five seconds, capped at ten minutes, and never shorter than what the
//! provider asked for. Deterministic, so a test can say exactly when the next attempt is due.

pub const PUSH_BACKOFF_BASE_MS: i64 = 5_000;
pub const PUSH_BACKOFF_MAX_MS: i64 = 10 * 60_000;

/// The wait after the `failures`-th consecutive failure (1 is the first).
pub fn push_backoff_ms(failures: i64, retry_after_ms: Option<f64>) -> f64 {
    let exponent = failures.saturating_sub(1).clamp(0, 16);
    let doubled = PUSH_BACKOFF_MAX_MS.min(PUSH_BACKOFF_BASE_MS << exponent) as f64;
    let asked = match retry_after_ms {
        Some(asked) if asked.is_finite() => asked.max(0.0),
        _ => 0.0,
    };
    doubled.max(asked.min((PUSH_BACKOFF_MAX_MS * 6) as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_from_five_seconds_to_ten_minutes() {
        let waits: Vec<f64> = (0..10).map(|n| push_backoff_ms(n, None)).collect();
        assert_eq!(
            waits,
            [
                5_000.0, 5_000.0, 10_000.0, 20_000.0, 40_000.0, 80_000.0, 160_000.0, 320_000.0, 600_000.0, 600_000.0
            ]
        );
        assert_eq!(push_backoff_ms(i64::MAX, None), 600_000.0);
    }

    #[test]
    fn is_never_shorter_than_the_provider_asked_within_an_hour() {
        assert_eq!(push_backoff_ms(1, Some(30_000.0)), 30_000.0);
        assert_eq!(push_backoff_ms(1, Some(1.0)), 5_000.0);
        assert_eq!(push_backoff_ms(1, Some(f64::NAN)), 5_000.0);
        assert_eq!(push_backoff_ms(1, Some(f64::INFINITY)), 5_000.0);
        assert_eq!(push_backoff_ms(1, Some(7_200_000.0)), 3_600_000.0);
    }
}
