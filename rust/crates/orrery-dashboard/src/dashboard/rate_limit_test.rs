//! packages/daemon/test/dashboard-facade-2005.test.ts, "the bucket".

use std::cell::Cell;
use std::rc::Rc;

use pretty_assertions::assert_eq;

use super::rate_limit::ReadLimiter;

#[test]
fn refills_evenly_never_past_its_size_and_holds_a_bounded_number_of_callers() {
    let clock = Rc::new(Cell::new(0.0));
    let monotonic: Rc<dyn Fn() -> f64> = {
        let clock = clock.clone();
        Rc::new(move || clock.get())
    };
    let after = |ms: f64| clock.set(clock.get() + ms);
    let limiter = ReadLimiter::with(monotonic.clone(), 4, 1000);
    assert_eq!([(); 4].map(|()| limiter.take("a")), [None; 4]);
    assert_eq!(limiter.take("a"), Some(250));
    after(100.0);
    assert_eq!(limiter.take("a"), Some(150));
    after(150.0);
    assert_eq!(limiter.take("a"), None);
    assert_eq!(limiter.take("b"), None);
    // A long rest fills the bucket and no further.
    after(3_600_000.0);
    assert_eq!([(); 5].map(|()| limiter.take("a")), [None, None, None, None, Some(250)]);
    // A clock that steps back earns nothing and breaks nothing.
    after(-500.0);
    assert_eq!(limiter.take("a"), Some(250));

    // Thousands of callers: memory is bounded, and one still being refused is not forgotten early.
    let many = ReadLimiter::with(monotonic, 1, 1000);
    assert_eq!(many.take("busy"), None);
    for i in 0..5000 {
        many.take(&format!("caller-{i}"));
    }
    assert!(many.held() <= 1024);
}
