//! `Clock`, from packages/core/src/util/clock.ts.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Injectable clock so the engine and tests are deterministic.
pub trait Clock {
    /// `Date.now()`: milliseconds since the Unix epoch.
    fn now(&self) -> i64;

    /// `new Date().toISOString()`.
    fn iso_now(&self) -> String {
        iso_from_ms(self.now())
    }
}

/// `new Date(ms).toISOString()`. A time no `Date` reaches (past the year 275760), where JavaScript
/// throws, is the furthest one it does.
pub fn iso_from_ms(ms: i64) -> String {
    orrery_js::date::to_iso_string(ms)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(since) => i64::try_from(since.as_millis()).unwrap_or(i64::MAX),
            Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(i64::MAX),
        }
    }
}

/// `systemClock`.
pub fn system_clock() -> Rc<dyn Clock> {
    Rc::new(SystemClock)
}

/// A clock tests move by hand. It starts at 2026-01-01T00:00:00.000Z.
#[derive(Clone, Debug)]
pub struct FakeClock(Rc<Cell<i64>>);

impl FakeClock {
    pub fn new() -> Self {
        Self::at(1_767_225_600_000)
    }

    pub fn at(ms: i64) -> Self {
        FakeClock(Rc::new(Cell::new(ms)))
    }

    pub fn advance(&self, ms: i64) {
        self.0.set(self.0.get() + ms);
    }

    pub fn set(&self, ms: i64) {
        self.0.set(ms);
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> i64 {
        self.0.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_times_as_to_iso_string_does() {
        let clock = FakeClock::new();
        assert_eq!(clock.iso_now(), "2026-01-01T00:00:00.000Z");
        clock.advance(1_005);
        assert_eq!(clock.iso_now(), "2026-01-01T00:00:01.005Z");
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(iso_from_ms(253_402_300_799_999), "9999-12-31T23:59:59.999Z");
        assert_eq!(iso_from_ms(253_402_300_800_000), "+010000-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(-62_167_219_200_001), "-000001-12-31T23:59:59.999Z");
        assert_eq!(iso_from_ms(i64::MAX), "+275760-09-13T00:00:00.000Z");
    }
}
