//! Trailing-separator cleanup for service URLs is linear and changes nothing else (#1314).
//!
//! The rows of the TypeScript's tables that are not here are in the recorded answers of
//! `protocol/wire.url`.

use std::time::{Duration, Instant};

use orrery_protocol::{socket_url_for, without_trailing_slashes};

#[test]
fn without_trailing_slashes_changes_only_the_end() {
    for (input, expected) in [
        ("https://api.example", "https://api.example"),
        ("https://api.example/", "https://api.example"),
        ("https://api.example///", "https://api.example"),
    ] {
        assert_eq!(without_trailing_slashes(input), expected);
    }
}

#[test]
fn returns_the_same_string_when_there_is_nothing_to_remove() {
    let value = "https://api.example/v1";
    assert!(std::ptr::eq(without_trailing_slashes(value), value));
}

#[test]
fn does_linear_work_on_a_long_run_of_separators_that_does_not_end_the_value() {
    // The input that made `/\/+$/` quadratic: a long run of slashes followed by something else.
    let slashes = "/".repeat(200_000);
    let hostile = format!("https://x{slashes}x");
    let started = Instant::now();
    for _ in 0..20 {
        assert!(without_trailing_slashes(&hostile) == hostile);
    }
    assert_eq!(without_trailing_slashes(&format!("https://x{slashes}")), "https://x");
    // About four million character reads in all; `/\/+$/` takes seconds for each call at this length.
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_socket_url_has_one_separator_before_its_path() {
    assert_eq!(socket_url_for("http://127.0.0.1:7777/"), "ws://127.0.0.1:7777/socket");
}
