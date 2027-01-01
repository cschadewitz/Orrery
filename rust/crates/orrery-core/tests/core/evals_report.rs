//! The eval report (#2469): counts, intervals checked against known answers, and verdicts that do not
//! overclaim. Port of packages/core/test/evals-report-2469.test.ts.

use orrery_core::evals::{
    CasePair, EvalComparison, EvalComparisonVerdict, EvalNotClearReason, EvalReportState, Interval,
    chance_of_no_difference, describe_eval_comparison, eval_report, parse_eval_suite, pass_rate_difference,
    pass_rate_difference_interval, pass_rate_interval, plan_eval_trials,
};
use orrery_js::json::{self, to_value};
use orrery_js::regexp::RegExp;
use orrery_model::EvalTrialPlan;
use orrery_model::evals::ExperimentState;
use serde_json::{Value, json};

const VARIANTS: [&str; 2] = ["base", "new"];

fn digest() -> String {
    format!("sha256:{}", "0".repeat(64))
}

/// What a trial came to: `pass`, `fail`, `ungraded`, `waiting`, or the fields it has.
type Outcome = Value;

fn experiment(
    cases: usize,
    variants: &[&str],
    repeats: i64,
    mut result: impl FnMut(&EvalTrialPlan) -> Outcome,
    outcome: &str,
) -> ExperimentState {
    let suite = json!({
        "id": "s",
        "target": { "workflow": "w" },
        "cases": (0..cases).map(|i| json!({ "id": format!("c{i}") })).collect::<Vec<_>>(),
        "variants": variants.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
        "repeats": repeats,
        "graders": [{ "id": "g", "type": "outcome" }],
    });
    let suite = parse_eval_suite(&json::stringify(&suite), "eval suite").expect("a suite");
    let trials = plan_eval_trials(&suite).into_iter().map(|plan| {
        let result = result(&plan);
        let mut trial = json!({ "plan": to_value(&plan), "attempt": 1, "round": 0, "grades": [] });
        let fields = trial.as_object_mut().expect("an object");
        match result {
            Value::String(way) if way == "waiting" => {
                fields.insert("attempt".to_owned(), json!(0));
            }
            Value::String(verdict) => {
                let ran = json!({
                    "status": "finished",
                    "outcome": "success",
                    "round": 1,
                    "grades": [{ "graderId": "g", "verdict": verdict, "reason": "r" }],
                });
                fields.extend(ran.as_object().expect("an object").clone());
            }
            given => {
                if given.get("status").is_none() {
                    fields.insert("status".to_owned(), json!("finished"));
                    fields.insert("outcome".to_owned(), json!("success"));
                }
                fields.extend(given.as_object().expect("an object").clone());
            }
        }
        trial
    });
    let trials: Vec<Value> = trials.collect();
    let mut state = json!({
        "experimentId": "exp_01ARZ3NDEKTSV4RRFFQ69G5FAV",
        "createdAt": "2026-12-25T00:00:00Z",
        "suite": to_value(&suite),
        "pins": { "suiteRevision": digest(), "workflows": {} },
        "trials": trials,
        "spent": [],
        "seq": 0,
    });
    if outcome != "running" {
        state["ended"] = json!({ "at": "2026-12-25T01:00:00Z", "outcome": outcome });
    }
    json::from_value(state).expect("an experiment")
}

/// Two variants, taken to the end.
fn completed(cases: usize, repeats: i64, result: impl FnMut(&EvalTrialPlan) -> Outcome) -> ExperimentState {
    experiment(cases, &VARIANTS, repeats, result, "completed")
}

fn alone(repeats: i64, result: impl FnMut(&EvalTrialPlan) -> Outcome) -> ExperimentState {
    experiment(1, &["base"], repeats, result, "completed")
}

fn only(experiment: &ExperimentState) -> EvalComparison {
    eval_report(experiment).expect("a report").comparisons.remove(0)
}

fn new_wins(trial: &EvalTrialPlan) -> Outcome {
    json!(if trial.variant_id == "new" { "pass" } else { "fail" })
}

fn table(passes: u32, trials: u32, base_passes: u32, base_trials: u32) -> CasePair {
    CasePair {
        passes,
        trials,
        base_passes,
        base_trials,
    }
}

fn difference_interval(cases: &[CasePair]) -> Interval {
    pass_rate_difference_interval(cases, 1).expect("an interval")
}

/// `toBeCloseTo`.
#[track_caller]
fn close(value: f64, to: f64, digits: i32) {
    assert!((value - to).abs() < 10f64.powi(-digits) / 2.0, "{value} is not {to}");
}

mod the_arithmetic {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn gives_wilsons_interval_for_a_rate() {
        // Newcombe 1998, table I.
        for (k, n, low, high) in [
            (81, 263, 0.2553, 0.3662),
            (15, 148, 0.0624, 0.1605),
            (0, 20, 0.0, 0.1611),
            (1, 29, 0.0061, 0.1718),
        ] {
            close(pass_rate_interval(k, n).low, low, 4);
            close(pass_rate_interval(k, n).high, high, 4);
        }
        assert_eq!(pass_rate_interval(0, 0), Interval { low: 0.0, high: 1.0 });
        assert_eq!(pass_rate_interval(7, 7).high, 1.0);
    }

    #[test]
    fn gives_miettinen_and_nurminens_interval_for_a_difference() {
        let cases = [table(56, 70, 48, 80)];
        close(pass_rate_difference(&cases).expect("a difference"), 0.2, 10);
        close(difference_interval(&cases).low, 0.0528, 4);
        close(difference_interval(&cases).high, 0.3382, 4);
    }

    #[test]
    fn gives_the_exact_chance_that_nothing_differs() {
        // One table is Fisher's test: 3 of 3 against 0 of 3 is one of 20 ways, on each side.
        close(chance_of_no_difference(&[table(3, 3, 0, 3)]), 2.0 / 20.0, 10);
        close(chance_of_no_difference(&[table(5, 5, 0, 5)]), 2.0 / 252.0, 10);
        // One trial each is the sign test: six cases all one way.
        close(chance_of_no_difference(&[table(1, 1, 0, 1); 6]), 2.0 / 64.0, 10);
        assert_eq!(chance_of_no_difference(&[table(4, 4, 4, 4)]), 1.0);
        assert_eq!(chance_of_no_difference(&[]), 1.0);
    }

    #[test]
    fn mirrors_when_the_two_are_swapped() {
        let there = difference_interval(&[table(5, 6, 1, 5), table(2, 4, 1, 6)]);
        let back = difference_interval(&[table(1, 5, 5, 6), table(1, 6, 2, 4)]);
        close(back.low, -there.high, 6);
        close(back.high, -there.low, 6);
    }
}

mod simulated_experiments {
    use super::*;

    /// A small seeded generator (mulberry32), so a simulation gives one answer.
    struct Seeded(u32);

    impl Seeded {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_add(0x6d2b_79f5);
            let a = self.0;
            let mut t = (a ^ (a >> 15)).wrapping_mul(1 | a);
            t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
            f64::from(t ^ (t >> 14)) / 2f64.powi(32)
        }

        fn count(&mut self, n: u32, p: f64) -> u32 {
            (0..n).map(|_| u32::from(self.next() < p)).sum()
        }

        fn draw(&mut self, cases: usize, n: u32, rate: fn(usize) -> f64, gain: f64) -> Vec<CasePair> {
            let case = |i| {
                let passes = self.count(n, f64::min(1.0, rate(i) + gain));
                table(passes, n, self.count(n, rate(i)), n)
            };
            (0..cases).map(case).collect()
        }
    }

    #[test]
    fn finds_no_difference_between_identical_variants_at_least_95_percent_of_the_time() {
        // A case's own chance of passing: a coin toss, usually right, or some easy and some hard.
        let rates: [(&str, fn(usize) -> f64); 3] = [
            ("a coin toss", |_| 0.5),
            ("usually right", |_| 0.9),
            ("easy and hard cases", |i| [0.95, 0.6, 0.2][i % 3]),
        ];
        for (name, rate) in rates {
            let mut random = Seeded(2469);
            for (cases, repeats) in [(1, 5), (5, 3), (10, 5), (30, 3)] {
                let runs = 600;
                let mut claimed = 0;
                for _ in 0..runs {
                    let Interval { low, high } = difference_interval(&random.draw(cases, repeats, rate, 0.0));
                    claimed += i32::from(low > 0.0 || high < 0.0);
                }
                // Two standard errors of a 5% rate over 600 runs is under 2 points.
                let share = f64::from(claimed) / f64::from(runs);
                assert!(share < 0.07, "{name}, {cases} cases x {repeats}: {share}");
            }
        }
    }

    #[test]
    fn covers_a_real_difference_about_95_percent_of_the_time_and_finds_it_with_enough_trials() {
        let mut random = Seeded(7);
        let runs = 500;
        let (mut covered, mut found) = (0, 0);
        for _ in 0..runs {
            let Interval { low, high } = difference_interval(&random.draw(10, 10, |_| 0.6, 0.2));
            covered += i32::from(low <= 0.2 && high >= 0.2);
            found += i32::from(low > 0.0);
        }
        let share = |count: i32| f64::from(count) / f64::from(runs);
        assert!((0.92..0.98).contains(&share(covered)), "{covered}");
        assert!(share(found) > 0.75, "{found}");
    }

    #[test]
    fn shares_one_5_percent_between_all_the_comparisons_of_a_report() {
        let mut random = Seeded(11);
        let variants = ["base", "a", "b", "c", "d", "e"];
        let runs = 300;
        let mut claimed = 0;
        for _ in 0..runs {
            let toss = |_: &EvalTrialPlan| json!(if random.next() < 0.5 { "pass" } else { "fail" });
            let report = eval_report(&experiment(5, &variants, 5, toss, "completed")).expect("a report");
            let mut verdicts = report.comparisons.iter().map(|comparison| comparison.verdict);
            claimed += i32::from(verdicts.any(|verdict| verdict != EvalComparisonVerdict::NotClear));
        }
        let share = f64::from(claimed) / f64::from(runs);
        assert!(share < 0.075, "{share}");
    }
}

mod the_report {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn calls_a_variant_better_or_worse_when_the_trials_support_it() {
        let wins = |winner: &str| {
            only(&completed(4, 5, |trial| {
                json!(if trial.variant_id == winner { "pass" } else { "fail" })
            }))
        };
        let new = wins("new");
        assert_eq!(new.verdict, EvalComparisonVerdict::Better);
        assert_eq!((new.difference, new.cases, new.complete), (Some(1.0), 4, true));
        assert_eq!(new.better_cases, ["c0", "c1", "c2", "c3"]);
        assert!(new.worse_cases.is_empty());
        assert_eq!(new.not_clear, None);
        let base = wins("base");
        assert_eq!(base.verdict, EvalComparisonVerdict::Worse);
        assert_eq!(base.difference, Some(-1.0));
        assert!(base.better_cases.is_empty());
    }

    #[test]
    fn is_not_clear_when_every_trial_is_the_same() {
        for (all, rate) in [("pass", 1.0), ("fail", 0.0)] {
            let report = eval_report(&completed(3, 4, |_| json!(all))).expect("a report");
            let rates: Vec<_> = report.variants.iter().map(|variant| variant.pass_rate).collect();
            assert_eq!(rates, [Some(rate), Some(rate)]);
            let comparison = &report.comparisons[0];
            assert_eq!(comparison.verdict, EvalComparisonVerdict::NotClear);
            assert_eq!(comparison.not_clear, Some(EvalNotClearReason::WithinChance));
            assert_eq!(comparison.difference, Some(0.0));
            let interval = comparison.interval.expect("an interval");
            assert!(interval.low < -0.05 && interval.high > 0.05, "{interval:?}");
        }
    }

    #[test]
    fn does_not_take_three_lucky_runs_for_an_answer() {
        let c = only(&completed(1, 3, new_wins));
        assert_eq!(c.not_clear, Some(EvalNotClearReason::WithinChance));
        assert_eq!(c.difference, Some(1.0));
        assert_eq!(c.better_cases, ["c0"]);
    }

    #[test]
    fn reports_an_experiment_in_which_nothing_ran() {
        let idle = experiment(2, &VARIANTS, 2, |_| json!("waiting"), "cancelled");
        let report = eval_report(&idle).expect("a report");
        assert!(!report.complete);
        assert_eq!(report.state, EvalReportState::Cancelled);
        assert_eq!((report.counts.planned, report.counts.unfinished), (8, 8));
        let base = to_value(&report.variants[0]);
        for absent in ["passRate", "medianDurationMs", "passRateInterval"] {
            assert_eq!(base.get(absent), None, "{absent}");
        }
        assert_eq!(base["cost"], json!({ "costs": [], "of": 0, "known": 0 }));
        let comparison = &report.comparisons[0];
        assert_eq!(comparison.not_clear, Some(EvalNotClearReason::NothingToCompare));
        assert_eq!(comparison.not_compared, ["c0", "c1"]);
        assert_eq!(comparison.difference, None);
    }

    #[test]
    fn puts_every_planned_trial_in_one_count_and_gives_the_counts_by_case() {
        let results = [
            json!("pass"),
            json!("fail"),
            json!("ungraded"),
            json!({ "status": "needs-person" }),
            json!({ "status": "not-run" }),
            json!({ "status": "timed-out" }),
            json!("waiting"),
        ];
        let result = |trial: &EvalTrialPlan| results[usize::try_from(trial.repeat - 1).expect("one")].clone();
        let report = eval_report(&experiment(1, &["base"], 7, result, "cost-limit")).expect("a report");
        let counts = json!({
            "planned": 7, "passed": 1, "failed": 2, "ungraded": 1, "needsPerson": 1, "notRun": 1, "unfinished": 1,
        });
        assert_eq!(to_value(&report.counts), counts);
        assert_eq!(
            to_value(&report.cases),
            json!([{ "caseId": "c0", "variants": [{ "variantId": "base", "counts": counts }] }])
        );
        close(report.variants[0].pass_rate.expect("a rate"), 1.0 / 3.0, 2);
        assert_eq!(report.comparisons, []);
    }

    #[test]
    fn does_not_let_undecided_trials_make_a_variant_look_better() {
        // The new variant passes whatever could be graded, but half could not be.
        let half = |result: Value| {
            only(&completed(4, 6, |trial| {
                match (trial.variant_id.as_str(), trial.repeat <= 3) {
                    ("base", true) => json!("pass"),
                    ("base", false) => json!("fail"),
                    (_, true) => result.clone(),
                    (_, false) => json!("pass"),
                }
            }))
        };
        assert_eq!(half(json!("pass")).verdict, EvalComparisonVerdict::Better);
        let undecided = Some(EvalNotClearReason::UndecidedTrials);
        let ungraded = half(json!("ungraded"));
        assert_eq!((ungraded.not_clear, ungraded.difference), (undecided, Some(0.5)));
        // Whatever the reason, the half that is missing could be the half it would fail.
        for status in ["needs-person", "not-run"] {
            assert_eq!(half(json!({ "status": status })).not_clear, undecided, "{status}");
        }
    }

    #[test]
    fn compares_only_cases_both_have_an_answer_for_and_names_the_others() {
        let c = only(&completed(3, 5, |trial| {
            if trial.variant_id == "new" && trial.case_id == "c0" {
                json!({ "status": "not-run" })
            } else {
                new_wins(trial)
            }
        }));
        assert_eq!((c.verdict, c.cases), (EvalComparisonVerdict::Better, 2));
        assert_eq!(c.not_compared, ["c0"]);
        assert_eq!(c.better_cases, ["c1", "c2"]);
    }

    #[test]
    fn says_an_experiment_that_did_not_finish_is_incomplete() {
        for (how, why) in [
            ("cancelled", EvalNotClearReason::Incomplete),
            ("cost-limit", EvalNotClearReason::Incomplete),
            ("failed", EvalNotClearReason::Incomplete),
            ("running", EvalNotClearReason::Running),
        ] {
            let late = |trial: &EvalTrialPlan| {
                if trial.repeat > 5 {
                    json!("waiting")
                } else {
                    new_wins(trial)
                }
            };
            let report = eval_report(&experiment(4, &VARIANTS, 6, late, how)).expect("a report");
            assert!(!report.complete);
            assert_eq!(report.state.as_str(), how);
            assert!(report.variants.iter().all(|variant| !variant.complete));
            let c = &report.comparisons[0];
            assert!(!c.complete);
            let words = describe_eval_comparison(c);
            assert!(words.starts_with("Incomplete experiment. "), "{words}");
            // However far ahead a variant is, there is no verdict and no 95% claim: only what was seen.
            assert_eq!(c.verdict, EvalComparisonVerdict::NotClear);
            assert_eq!(c.not_clear, Some(why));
            assert_eq!((c.difference, c.interval), (Some(1.0), None));
            for variant in &report.variants {
                assert!(variant.pass_rate_interval.is_none() && variant.pass_rate.is_some());
            }
            for claim in ["95%", "better than base on", "worse than base on"] {
                assert!(!words.contains(claim), "{words}");
            }
        }
    }

    #[test]
    fn names_no_winner_when_an_early_lead_on_the_easy_cases_ends_at_the_cost_limit() {
        // The easy cases finish first and the new variant wins them all. The budget stops the hard ones,
        // all of which it would have lost.
        let easy = |trial: &EvalTrialPlan| trial.case_id.as_str() < "c4";
        let truth = |trial: &EvalTrialPlan| {
            let passes = easy(trial) == (trial.variant_id == "new");
            json!(if passes { "pass" } else { "fail" })
        };
        let but = |other: Value| move |trial: &EvalTrialPlan| if easy(trial) { truth(trial) } else { other.clone() };
        let stopped = only(&experiment(8, &VARIANTS, 6, but(json!("waiting")), "cost-limit"));
        assert_eq!(stopped.not_clear, Some(EvalNotClearReason::Incomplete));
        assert_eq!(stopped.difference, Some(1.0));
        assert_eq!(stopped.better_cases, ["c0", "c1", "c2", "c3"]);
        assert_eq!(stopped.not_compared, ["c4", "c5", "c6", "c7"]);
        let whole = only(&completed(8, 6, truth));
        assert_eq!(
            (whole.verdict, whole.difference),
            (EvalComparisonVerdict::NotClear, Some(0.0))
        );
        // The same hole in an experiment that did complete is no better evidence.
        let missing = only(&completed(8, 6, but(json!({ "status": "not-run" }))));
        assert_eq!(missing.not_clear, Some(EvalNotClearReason::UndecidedTrials));
    }

    #[test]
    fn only_describes_an_experiment_whose_trials_shared_a_workspace() {
        let mut e = completed(4, 5, new_wins);
        e.suite.workspace = orrery_model::EvalSuiteWorkspace::Shared;
        let report = eval_report(&e).expect("a report");
        assert!(report.complete);
        assert_eq!(to_value(&report)["workspace"], "shared");
        let c = &report.comparisons[0];
        assert_eq!(c.not_clear, Some(EvalNotClearReason::SharedWorkspace));
        assert_eq!((c.difference, c.interval), (Some(1.0), None));
        assert_eq!(report.variants[0].pass_rate_interval, None);
        let words = describe_eval_comparison(c);
        let said = RegExp::new("shared a workspace.*Difference seen", "").expect("a pattern");
        assert!(said.test(&words), "{words}");
    }

    #[test]
    fn is_incomplete_with_a_trial_unfinished_whatever_the_journal_says() {
        let e = completed(1, 2, |trial| json!(if trial.repeat == 2 { "waiting" } else { "pass" }));
        let report = eval_report(&e).expect("a report");
        assert_eq!((report.state, report.complete), (EvalReportState::Completed, false));
    }

    #[test]
    fn gives_the_median_time_of_the_trials_that_ran_and_what_is_known_of_the_cost() {
        let usd = |amount: f64, whole: bool| json!({ "costs": [{ "currency": "USD", "amount": amount }], "costComplete": whole });
        let results = [
            json!({ "durationMs": 100, "usage": usd(1.0, true) }),
            json!({ "durationMs": 300, "usage": usd(2.0, false) }),
            json!({ "durationMs": 200, "usage": { "costs": [], "costComplete": false } }),
            json!({ "durationMs": 900, "status": "timed-out", "usage": usd(3.0, true), "attempt": 2 }),
            json!({ "durationMs": 1, "status": "needs-person", "usage": usd(0.5, true) }),
        ];
        let e = alone(5, |trial| {
            results[usize::try_from(trial.repeat - 1).expect("one")].clone()
        });
        let base = to_value(&eval_report(&e).expect("a report").variants[0]);
        assert_eq!(base["medianDurationMs"], 250);
        // The one that was tried twice does not count as known: the first try's cost is gone.
        assert_eq!(
            base["cost"],
            json!({ "costs": [{ "currency": "USD", "amount": 6.5 }], "of": 5, "known": 2 })
        );
    }

    #[test]
    fn keeps_what_judges_spent_apart_from_what_the_variants_did() {
        let e = alone(2, |trial| {
            let mut judge = json!({ "agentId": "a", "rubricRevision": digest() });
            if trial.repeat == 1 {
                judge["usage"] = json!({ "costs": [{ "currency": "USD", "amount": 0.25 }], "costComplete": true });
            }
            json!({
                "round": 1,
                "usage": { "costs": [{ "currency": "USD", "amount": 1 }], "costComplete": true },
                "grades": [{ "graderId": "g", "verdict": "pass", "reason": "r", "judge": judge }],
            })
        });
        let report = to_value(&eval_report(&e).expect("a report"));
        assert_eq!(
            report["variants"][0]["cost"]["costs"],
            json!([{ "currency": "USD", "amount": 2 }])
        );
        assert_eq!(
            report["judging"],
            json!({ "costs": [{ "currency": "USD", "amount": 0.25 }], "of": 2, "known": 1 })
        );
    }

    #[test]
    fn gives_everything_that_was_spent_as_the_journal_counted_it() {
        let mut e = completed(1, 1, |_| json!("pass"));
        let spent = json!([{ "currency": "USD", "amount": 4 }, { "currency": "EUR", "amount": 1 }]);
        e.spent = json::from_value(spent).expect("costs");
        let report = eval_report(&e).expect("a report");
        assert_eq!(report.spent, [e.spent[1].clone(), e.spent[0].clone()]);
    }

    #[test]
    fn fails_a_trial_whose_workflow_failed_whatever_its_graders_liked() {
        let mut e = alone(1, |_| json!("pass"));
        let text = json!({
            "id": "g", "type": "text", "artifact": "a", "contains": "x", "ignoreCase": false, "required": true,
        });
        e.suite.graders = vec![json::from_value(text).expect("a grader")];
        assert_eq!(eval_report(&e).expect("a report").counts.passed, 1);
        e.trials[0].outcome = Some(orrery_model::EvalTrialOutcome::Failure);
        let counts = eval_report(&e).expect("a report").counts;
        assert_eq!((counts.passed, counts.failed), (0, 1));
    }

    #[test]
    fn says_a_comparison_in_words() {
        let say = |repeats: i64| describe_eval_comparison(&only(&completed(1, repeats, new_wins)));
        let better = RegExp::new(
            r"^new is better than base on these cases\. Difference \+100 points, 95% interval \+\d+ to \+100, over 1 case\.$",
            "",
        );
        assert!(better.expect("a pattern").test(&say(10)), "{}", say(10));
        let unclear = "Not clear whether new is better or worse than base: a difference like this could be";
        assert!(say(2).starts_with(unclear), "{}", say(2));
    }

    // Not in the TypeScript test: its journal's reader refuses such a trial before a report is made.
    #[test]
    fn refuses_a_trial_of_no_case_in_the_suite() {
        let mut e = completed(1, 1, |_| json!("pass"));
        e.trials[0].plan.case_id = "other".to_owned();
        let error = eval_report(&e).expect_err("refused");
        assert_eq!(error.message(), "trial c0.base.1 is of no case or variant in the suite");
    }
}
