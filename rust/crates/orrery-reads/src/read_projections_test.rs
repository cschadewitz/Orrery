//! packages/daemon/test/dashboard-invalidations-2007.test.ts ("the coalescer the read families
//! share") and dashboard-facade-2005.test.ts (the row budget and the title).

use orrery_js::string;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn merged() -> ChangeCoalescer<i64> {
    ChangeCoalescer::new(1000.0, 3, |held, next| *held = (*held).max(next))
}

fn entries(list: &[(&str, i64)]) -> Vec<(String, i64)> {
    list.iter().map(|(key, value)| ((*key).to_owned(), *value)).collect()
}

#[test]
fn releases_a_keys_first_change_at_once_and_the_rest_of_the_interval_together() {
    let mut held = merged();
    assert!(held.offer("a", 1, 0.0));
    assert_eq!(held.take(0.0), entries(&[("a", 1)]));
    for at in (1..1000).step_by(100) {
        assert!(held.offer("a", at, at as f64));
    }
    assert_eq!(held.take(999.0), []);
    assert_eq!(held.next_due(), Some(1000.0));
    assert_eq!(held.take(1000.0), entries(&[("a", 901)]));
    assert_eq!(held.next_due(), None);
}

#[test]
fn is_due_at_once_again_after_a_quiet_interval() {
    let mut held = merged();
    held.offer("a", 1, 0.0);
    held.take(0.0);
    held.offer("a", 2, 5000.0);
    assert_eq!(held.take(5000.0), entries(&[("a", 2)]));
}

#[test]
fn refuses_a_new_key_when_it_is_full_keeps_merging_the_ones_it_holds_and_frees_a_key_after_its_interval() {
    let mut held = merged();
    for key in ["a", "b", "c"] {
        assert!(held.offer(key, 1, 0.0));
    }
    assert!(!held.offer("d", 1, 0.0));
    assert!(held.offer("a", 7, 0.0));
    assert_eq!(held.len(), 3);
    assert_eq!(held.take(0.0), entries(&[("a", 7), ("b", 1), ("c", 1)]));
    // Released keys are still remembered for their interval: they count.
    assert!(!held.offer("d", 1, 500.0));
    assert!(held.offer("a", 8, 500.0));
    assert!(held.offer("d", 1, 1000.0));
    held.clear();
    assert_eq!((held.len(), held.next_due()), (0, None));
}

#[test]
fn a_row_budget_counts_what_it_takes_and_refuses_what_does_not_fit() {
    let mut budget = RowBudget::of(20);
    assert!(budget.take(&json!({ "a": 1 })));
    assert!(!budget.take(&json!({ "a": "0123456789" })));
    assert!(budget.take(&json!({ "b": 22 })));
    // Each row is counted with the comma that follows it.
    assert!(budget.take(&json!({})));
    assert!(!budget.take(&json!({})));
}

#[test]
fn a_title_is_one_line_of_what_a_person_can_read_cut_to_length() {
    let hidden = "\u{202e}\u{200b}\u{2066}\u{feff}\u{0007}\u{009b}";
    assert_eq!(public_title(&format!(" Ship{hidden}it \n\t now ")), "Ship it now");
    let length = PROJECTION_SUMMARY_LENGTH as usize;
    let cut = public_title(&format!("{}\u{1f680}", "x".repeat(length - 1)));
    assert_eq!(cut, "x".repeat(length - 1));
    assert_eq!(string::len(&public_title(&"y".repeat(900))), length);
}

#[test]
fn asks_wait_longest_first_and_then_by_id() {
    let early = ("2026-12-01T00:00:00.000Z", "b");
    let late = ("2026-12-01T00:00:01.000Z", "a");
    assert_eq!(compare_inputs(early, late), Ordering::Less);
    assert_eq!(compare_inputs(late, early), Ordering::Greater);
    assert_eq!(compare_inputs(early, (early.0, "a")), Ordering::Greater);
    assert_eq!(compare_inputs(early, early), Ordering::Equal);
    // What is no date has a place too: a sort may panic over an order that contradicts itself.
    let never = ("soon", "c");
    assert_eq!(compare_inputs(never, late), Ordering::Less);
    assert_eq!(compare_inputs(never, early), Ordering::Less);
    assert_eq!(compare_inputs(never, ("never", "b")), Ordering::Greater);
}
