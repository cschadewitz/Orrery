//! The arithmetic of an eval report (#2469): how sure a pass rate is, and a difference between two.
//!
//! A comparison is made inside each case and then added up, because cases differ in how hard they are.
//! It is about the suite's own cases: what would change if the same suite ran again, not what other
//! cases would show.
//!
//! The usual shortcut, one interval per case combined, was tried and calls two identical variants
//! different up to a quarter of the time with few repeats. This uses the stratified score interval of
//! Miettinen and Nurminen (1985), and lets it leave out zero only when the exact conditional test of
//! the same table (Cochran, Mantel and Haenszel) also rejects "no difference". That test holds its
//! error rate at any size, so the interval's claim that there is a difference does too.

use std::f64::consts::PI;

use orrery_base::{OrreryError, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    pub low: f64,
    pub high: f64,
}

/// One case's passes and trials, for the variant and for the baseline. Both have at least one trial.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CasePair {
    pub passes: u32,
    pub trials: u32,
    pub base_passes: u32,
    pub base_trials: u32,
}

/// 1.96 and what replaces it when 1 to 9 comparisons share one 5% chance of a false claim (Bonferroni).
const Z: [f64; 9] = [1.96, 2.2414, 2.394, 2.4977, 2.5758, 2.6383, 2.69, 2.7344, 2.7729];
const ERROR_RATE: f64 = 0.05;

/// `Math.max(low, Math.min(high, x))`: `f64::clamp` panics where the bounds cross.
fn clamp(x: f64, low: f64, high: f64) -> f64 {
    x.min(high).max(low)
}

/// The 95% Wilson interval of a pass rate. Any rate at all when nothing was tried.
pub fn pass_rate_interval(passes: u32, trials: u32) -> Interval {
    if trials == 0 {
        return Interval { low: 0.0, high: 1.0 };
    }
    let n = f64::from(trials);
    let zz = Z[0] * Z[0];
    let p = f64::from(passes) / n;
    let middle = p + zz / (2.0 * n);
    let half = Z[0] * ((p * (1.0 - p)) / n + zz / (4.0 * n * n)).sqrt();
    let scale = 1.0 + zz / n;
    // Rounding must not leave the rate itself outside its interval at 0 and at 1.
    Interval {
        low: if passes == 0 { 0.0 } else { (middle - half) / scale },
        high: if passes == trials { 1.0 } else { (middle + half) / scale },
    }
}

/// A pair as numbers to reckon with.
#[derive(Clone, Copy)]
struct Rates {
    trials: f64,
    base_trials: f64,
    rate: f64,
    base_rate: f64,
    /// What a case counts for: more when both variants have more trials in it. Equal in a whole experiment.
    weight: f64,
}

impl From<&CasePair> for Rates {
    fn from(c: &CasePair) -> Self {
        let (trials, base_trials) = (f64::from(c.trials), f64::from(c.base_trials));
        Rates {
            trials,
            base_trials,
            rate: f64::from(c.passes) / trials,
            base_rate: f64::from(c.base_passes) / base_trials,
            weight: (trials * base_trials) / (trials + base_trials),
        }
    }
}

/// The difference in pass rate, variant minus baseline, over the cases. `None` with no case.
pub fn pass_rate_difference(cases: &[CasePair]) -> Option<f64> {
    let mut weight = 0.0;
    let mut sum = 0.0;
    for c in cases.iter().map(Rates::from) {
        weight += c.weight;
        sum += c.weight * (c.rate - c.base_rate);
    }
    (weight != 0.0).then(|| sum / weight)
}

/// The baseline rate that best explains one case if the variant's were exactly `difference` higher.
#[allow(clippy::many_single_char_names)]
fn likeliest_base_rate(of: Rates, difference: f64) -> f64 {
    // The closed form of Farrington and Manning (1990) for the root of a cubic.
    let ratio = of.base_trials / of.trials;
    let (p, q) = (of.rate, of.base_rate);
    let a = 1.0 + ratio;
    let b = -(1.0 + ratio + p + ratio * q + difference * (ratio + 2.0));
    let c = difference * difference + difference * (2.0 * p + ratio + 1.0) + p + ratio * q;
    let d = -p * difference * (1.0 + difference);
    let v = b.powi(3) / (27.0 * a.powi(3)) - (b * c) / (6.0 * a * a) + d / (2.0 * a);
    let u = (if v > 0.0 { 1.0 } else { -1.0 }) * ((b * b) / (9.0 * a * a) - c / (3.0 * a)).max(0.0).sqrt();
    let angle = if u == 0.0 {
        0.0
    } else {
        (PI + clamp(v / u.powi(3), -1.0, 1.0).acos()) / 3.0
    };
    let rate = 2.0 * u * angle.cos() - b / (3.0 * a);
    clamp(rate - difference, (-difference).max(0.0), (1.0 - difference).min(1.0))
}

/// Every difference a score test at `z` does not reject.
fn score_interval(cases: &[Rates], observed: f64, z: f64) -> Interval {
    let weight: f64 = cases.iter().fold(0.0, |sum, c| sum + c.weight);
    let rejected = |difference: f64| {
        let mut variance = 0.0;
        for c in cases {
            let base = likeliest_base_rate(*c, difference);
            let rate = base + difference;
            let n = c.trials + c.base_trials;
            variance +=
                (c.weight.powi(2) * ((rate * (1.0 - rate)) / c.trials + (base * (1.0 - base)) / c.base_trials) * n)
                    / (n - 1.0);
        }
        (observed - difference).abs() > (z * variance.max(0.0).sqrt()) / weight
    };
    let limit = |end: f64| {
        if !rejected(end) {
            return end;
        }
        let mut outside = end;
        let mut inside = observed;
        for _ in 0..40 {
            let middle = f64::midpoint(outside, inside);
            if rejected(middle) {
                outside = middle;
            } else {
                inside = middle;
            }
        }
        outside
    };
    Interval {
        low: limit(-1.0),
        high: limit(1.0),
    }
}

/// `ln(n!)`.
fn log_factorial(n: u32) -> f64 {
    (2..=n).fold(0.0, |sum, i| sum + f64::from(i).ln())
}

fn log_choose(n: u32, k: u32) -> f64 {
    log_factorial(n) - log_factorial(k) - log_factorial(n - k)
}

/// How likely passes at least this lopsided are if, in every case, the two variants were the same: the
/// exact two-sided test, given how many passes each case had in all.
pub fn chance_of_no_difference(cases: &[CasePair]) -> f64 {
    // The distribution of the variant's total passes, built up a case at a time. `first` is its lowest total.
    let mut chances = vec![1.0];
    let mut first = 0;
    let mut total = 0;
    for c in cases {
        let passes = c.passes + c.base_passes;
        let fewest = passes.saturating_sub(c.base_trials);
        let most = passes.min(c.trials);
        let all = log_choose(c.trials + c.base_trials, passes);
        let mut next = vec![0.0; chances.len() + (most - fewest) as usize];
        for (shift, k) in (fewest..=most).enumerate() {
            let chance = (log_choose(c.trials, k) + log_choose(c.base_trials, passes - k) - all).exp();
            for (at, so) in next[shift..].iter_mut().zip(&chances) {
                *at += so * chance;
            }
        }
        chances = next;
        first += fewest;
        total += c.passes;
    }
    let mut at_most = 0.0;
    let mut at_least = 0.0;
    for (passes, chance) in (first..).zip(&chances) {
        if passes <= total {
            at_most += chance;
        }
        if passes >= total {
            at_least += chance;
        }
    }
    (2.0 * f64::min(at_most, at_least)).min(1.0)
}

/// The interval of a difference in pass rate. `comparisons` is how many are made in the same report:
/// the 95% is for all of them together, so comparing nine variants is not nine chances to be wrong.
pub fn pass_rate_difference_interval(cases: &[CasePair], comparisons: usize) -> Result<Interval> {
    let Some(observed) = pass_rate_difference(cases) else {
        return Ok(Interval { low: -1.0, high: 1.0 });
    };
    let Some(z) = comparisons.checked_sub(1).and_then(|at| Z.get(at)) else {
        return Err(OrreryError::plain(format!("no interval for {comparisons} comparisons")));
    };
    let rates: Vec<Rates> = cases.iter().map(Rates::from).collect();
    let Interval { low, high } = score_interval(&rates, observed, *z);
    Ok(if chance_of_no_difference(cases) > ERROR_RATE / comparisons as f64 {
        Interval {
            low: low.min(0.0),
            high: high.max(0.0),
        }
    } else {
        Interval { low, high }
    })
}
