/** Chance that a seed fixes, so that two daemons are asked the same. */
export function seeded(seed) {
  let state = seed >>> 0;
  const random = () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), state | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  const chance = (part) => random() < part;
  const upTo = (max) => Math.floor(random() * (max + 1));
  const pick = (list) => list[Math.floor(random() * list.length)];
  return { chance, upTo, pick };
}
