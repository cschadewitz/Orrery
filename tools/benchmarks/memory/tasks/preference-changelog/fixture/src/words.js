// textkit: counting words.

/** The number of words in `text`, separated by white space. */
export function countWords(text) {
  return String(text).split(/\s+/).filter(Boolean).length;
}
