/** The common standalone credential formats Orrery recognizes in text, for redaction (not secret discovery). */
const CREDENTIAL =
  /sk-(?:proj-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|eyJ/g;
const JWT_START = "eyJ";

/**
 * Where `text` holds a recognizable credential, in order and without overlap. A JWT
 * (`eyJ….eyJ….…`) is followed by hand, each part measured once: as one expression, every
 * `eyJ` inside a long part would read that part again, and a text of nothing else would hold
 * the process for seconds.
 */
export function credentialSpans(text: string): { start: number; end: number }[] {
  const spans: { start: number; end: number }[] = [];
  const pattern = new RegExp(CREDENTIAL);
  const part = /[A-Za-z0-9_-]*/y;
  const partEnd = (from: number): number => {
    part.lastIndex = from;
    part.exec(text);
    return part.lastIndex;
  };
  // The first part last measured, and where a JWT whose first part it is would end.
  let measured = 0;
  let jwtEnd: number | undefined;
  for (let match = pattern.exec(text); match; match = pattern.exec(text)) {
    const start = match.index;
    if (match[0] !== JWT_START) {
      spans.push({ start, end: pattern.lastIndex });
      continue;
    }
    const content = start + JWT_START.length;
    if (content > measured) {
      measured = partEnd(content);
      jwtEnd = undefined;
      const second = measured + 1;
      if (text[measured] === "." && text.startsWith(JWT_START, second)) {
        const secondEnd = partEnd(second);
        const third = secondEnd + 1;
        if (secondEnd > second + JWT_START.length && text[secondEnd] === ".") {
          const end = partEnd(third);
          if (end > third) jwtEnd = end;
        }
      }
    }
    if (jwtEnd === undefined || content >= measured) continue;
    spans.push({ start, end: jwtEnd });
    pattern.lastIndex = jwtEnd;
  }
  return spans;
}

/** `text` with every recognizable credential replaced by `replacement`. */
export function redactCredentials(text: string, replacement = "[REDACTED]"): string {
  let out = "";
  let from = 0;
  for (const { start, end } of credentialSpans(text)) {
    out += text.slice(from, start) + replacement;
    from = end;
  }
  return out + text.slice(from);
}
