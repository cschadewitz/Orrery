/**
 * The arithmetic of an eval report (#2469): how sure a pass rate is, and a difference between two.
 *
 * A comparison is made inside each case and then added up, because cases differ in how hard they are.
 * It is about the suite's own cases: what would change if the same suite ran again, not what other
 * cases would show.
 *
 * The usual shortcut, one interval per case combined, was tried and calls two identical variants
 * different up to a quarter of the time with few repeats. This uses the stratified score interval of
 * Miettinen and Nurminen (1985), and lets it leave out zero only when the exact conditional test of
 * the same table (Cochran, Mantel and Haenszel) also rejects "no difference". That test holds its
 * error rate at any size, so the interval's claim that there is a difference does too.
 */

export interface Interval {
  low: number;
  high: number;
}

/** One case's passes and trials, for the variant and for the baseline. Both have at least one trial. */
export interface CasePair {
  passes: number;
  trials: number;
  basePasses: number;
  baseTrials: number;
}

/** 1.96 and what replaces it when 1 to 9 comparisons share one 5% chance of a false claim (Bonferroni). */
const Z = [1.96, 2.2414, 2.394, 2.4977, 2.5758, 2.6383, 2.69, 2.7344, 2.7729] as const;
const ERROR_RATE = 0.05;

const clamp = (x: number, low: number, high: number): number => Math.max(low, Math.min(high, x));

/** The 95% Wilson interval of a pass rate. Any rate at all when nothing was tried. */
export function passRateInterval(passes: number, trials: number): Interval {
  if (trials === 0) return { low: 0, high: 1 };
  const zz = Z[0] * Z[0];
  const p = passes / trials;
  const middle = p + zz / (2 * trials);
  const half = Z[0] * Math.sqrt((p * (1 - p)) / trials + zz / (4 * trials * trials));
  const scale = 1 + zz / trials;
  // Rounding must not leave the rate itself outside its interval at 0 and at 1.
  return { low: passes === 0 ? 0 : (middle - half) / scale, high: passes === trials ? 1 : (middle + half) / scale };
}

/** What a case counts for: more when both variants have more trials in it. Equal in a whole experiment. */
const weightOf = (c: CasePair): number => (c.trials * c.baseTrials) / (c.trials + c.baseTrials);

/** The difference in pass rate, variant minus baseline, over the cases. `undefined` with no case. */
export function passRateDifference(cases: readonly CasePair[]): number | undefined {
  let weight = 0;
  let sum = 0;
  for (const c of cases) {
    weight += weightOf(c);
    sum += weightOf(c) * (c.passes / c.trials - c.basePasses / c.baseTrials);
  }
  return weight === 0 ? undefined : sum / weight;
}

/** The baseline rate that best explains one case if the variant's were exactly `difference` higher. */
function likeliestBaseRate(c: CasePair, difference: number): number {
  // The closed form of Farrington and Manning (1990) for the root of a cubic.
  const ratio = c.baseTrials / c.trials;
  const p = c.passes / c.trials;
  const q = c.basePasses / c.baseTrials;
  const A = 1 + ratio;
  const B = -(1 + ratio + p + ratio * q + difference * (ratio + 2));
  const C = difference * difference + difference * (2 * p + ratio + 1) + p + ratio * q;
  const D = -p * difference * (1 + difference);
  const v = B ** 3 / (27 * A ** 3) - (B * C) / (6 * A * A) + D / (2 * A);
  const u = (v > 0 ? 1 : -1) * Math.sqrt(Math.max(0, (B * B) / (9 * A * A) - C / (3 * A)));
  const angle = u === 0 ? 0 : (Math.PI + Math.acos(clamp(v / u ** 3, -1, 1))) / 3;
  const rate = 2 * u * Math.cos(angle) - B / (3 * A);
  return clamp(rate - difference, Math.max(0, -difference), Math.min(1, 1 - difference));
}

/** Every difference a score test at `z` does not reject. */
function scoreInterval(cases: readonly CasePair[], observed: number, z: number): Interval {
  const weight = cases.reduce((sum, c) => sum + weightOf(c), 0);
  const rejected = (difference: number): boolean => {
    let variance = 0;
    for (const c of cases) {
      const base = likeliestBaseRate(c, difference);
      const rate = base + difference;
      const n = c.trials + c.baseTrials;
      variance +=
        (weightOf(c) ** 2 * ((rate * (1 - rate)) / c.trials + (base * (1 - base)) / c.baseTrials) * n) / (n - 1);
    }
    return Math.abs(observed - difference) > (z * Math.sqrt(Math.max(0, variance))) / weight;
  };
  const limit = (end: -1 | 1): number => {
    if (!rejected(end)) return end;
    let outside: number = end;
    let inside = observed;
    for (let i = 0; i < 40; i++) {
      const middle = (outside + inside) / 2;
      if (rejected(middle)) outside = middle;
      else inside = middle;
    }
    return outside;
  };
  return { low: limit(-1), high: limit(1) };
}

/** `ln(n!)`. */
function logFactorial(n: number): number {
  let sum = 0;
  for (let i = 2; i <= n; i++) sum += Math.log(i);
  return sum;
}
const logChoose = (n: number, k: number): number => logFactorial(n) - logFactorial(k) - logFactorial(n - k);

/**
 * How likely passes at least this lopsided are if, in every case, the two variants were the same: the
 * exact two-sided test, given how many passes each case had in all.
 */
export function chanceOfNoDifference(cases: readonly CasePair[]): number {
  // The distribution of the variant's total passes, built up a case at a time. `first` is its lowest total.
  let chances = [1];
  let first = 0;
  let total = 0;
  for (const c of cases) {
    const passes = c.passes + c.basePasses;
    const fewest = Math.max(0, passes - c.baseTrials);
    const most = Math.min(passes, c.trials);
    const all = logChoose(c.trials + c.baseTrials, passes);
    const next = new Array<number>(chances.length + most - fewest).fill(0);
    for (let k = fewest; k <= most; k++) {
      const chance = Math.exp(logChoose(c.trials, k) + logChoose(c.baseTrials, passes - k) - all);
      chances.forEach((so, i) => (next[i + k - fewest]! += so * chance));
    }
    chances = next;
    first += fewest;
    total += c.passes;
  }
  let atMost = 0;
  let atLeast = 0;
  chances.forEach((chance, i) => {
    if (first + i <= total) atMost += chance;
    if (first + i >= total) atLeast += chance;
  });
  return Math.min(1, 2 * Math.min(atMost, atLeast));
}

/**
 * The interval of a difference in pass rate. `comparisons` is how many are made in the same report:
 * the 95% is for all of them together, so comparing nine variants is not nine chances to be wrong.
 */
export function passRateDifferenceInterval(cases: readonly CasePair[], comparisons = 1): Interval {
  const observed = passRateDifference(cases);
  if (observed === undefined) return { low: -1, high: 1 };
  const z = Z[comparisons - 1];
  if (z === undefined) throw new RangeError(`no interval for ${comparisons} comparisons`);
  const { low, high } = scoreInterval(cases, observed, z);
  return chanceOfNoDifference(cases) > ERROR_RATE / comparisons
    ? { low: Math.min(low, 0), high: Math.max(high, 0) }
    : { low, high };
}
