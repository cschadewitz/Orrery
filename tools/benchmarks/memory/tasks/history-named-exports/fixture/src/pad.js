// strkit: padding text to a width.

/** `text` padded on the right with spaces to `width` characters. */
export default function pad(text, width) {
  return String(text).padEnd(width);
}
