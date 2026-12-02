// namekit: capitalising a word.

/** `word` with its first letter in upper case. */
export function capitalize(word) {
  const value = String(word);
  return value.slice(0, 1).toUpperCase() + value.slice(1);
}
