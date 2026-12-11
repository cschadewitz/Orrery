/** A count that agrees with its noun: `1 fixture packet`, `3 fixture packets` (RULES.md rule 15). */
export function counted(n: number, noun: string): string {
  return `${n}\u00a0${n === 1 ? noun : `${noun}s`}`;
}
