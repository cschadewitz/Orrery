/**
 * How wide a permission rule's paths and title pattern are: whether each narrows the rule to
 * something, or reaches (nearly) everything while looking like it does. Used only for an `allow`
 * in the sidecar (`isWildcardPermissionRule`). Lexical and node-free, so the app can say which
 * saved rules are ignored by the same test the loader ignores them by.
 */

/** Fewer literal characters than this, in a pattern that is not one exact title, name nothing. */
const TITLE_LITERALS_MIN = 3;

/**
 * Whether a normalised path is the top of a file system, or only ways up out of the workspace:
 * `/`, `C:/`, a network server without a share, `../..`, and the workspace root (`""`).
 */
export function isRootPath(path: string): boolean {
  return /^(?:[A-Za-z]:)?\/*$/.test(path) || /^\/\/[^/]*$/.test(path) || /^\.\.(?:\/\.\.)*$/.test(path);
}

/**
 * Whether a normalised prefix covers a file system or somebody's whole home directory. A prefix
 * is compared character by character, so `/h` covers everything `/home` does, and `C` a whole
 * Windows drive.
 */
export function isWidePathPrefix(prefix: string): boolean {
  if (isRootPath(prefix) || /^[A-Za-z]$/.test(prefix)) return true;
  const path = prefix.replace(/^[A-Za-z]:/, "").toLowerCase();
  if (!path.startsWith("/")) return false;
  return ["/home/", "/users/", "/root"].some((top) => top.startsWith(path)) || /^\/(?:home|users)\/[^/]*$/.test(path);
}

/**
 * Whether a title pattern names something: every title it matches holds at least a few literal
 * characters the pattern spells out, or it is one of a few exact titles (`^ok$`, which is what
 * Orrery writes for a short title). `.`, `[^]`, `\w+`, `^(?!x)` and `a|.` name nothing. Asked of the
 * pattern itself and not by trying it on sample titles, since a pattern can be written around
 * any sample. An invalid pattern names something: it never matches for an allow.
 */
export function titlePatternNamesSomething(pattern: string): boolean {
  try {
    new RegExp(pattern);
  } catch {
    return true;
  }
  try {
    return readAlternatives(pattern).every(
      (part) => part.literals >= TITLE_LITERALS_MIN || (part.exact && part.from && part.to),
    );
  } catch {
    // Too deeply nested to read: nothing shows that it names anything.
    return false;
  }
}

/** One alternative of a pattern: what every text it matches must hold. */
interface Part {
  /** Literal characters any match holds, at the least. */
  literals: number;
  /** Nothing in it stands for a character the pattern does not spell out. */
  exact: boolean;
  /** It starts with `^`, and ends with `$`. */
  from: boolean;
  to: boolean;
}

/**
 * The units of a pattern, each read where the last one ended. Each expression reads a character
 * at most once: a rule comes from a file, and a long one must not hold up whoever loads it.
 */
const UNIT = {
  group: /\((?:\?(?:<?[=!]|<[^<>]*>|[a-z-]*:))?/y,
  boundary: /\\[bB]/y,
  escaped: /\\(?:x[0-9A-Fa-f]{2}|u[0-9A-Fa-f]{4}|[tnrfv]|[^A-Za-z0-9])/y,
  choice: /\\[^]|\./y,
  times: /(?:([*+?])|\{(\d+)(?:(,)(\d*))?\})\??/y,
};

/** The top-level alternatives of a valid pattern, read conservatively: what is not known counts for nothing. */
function readAlternatives(source: string): Part[] {
  let at = 0;
  const take = (unit: RegExp): RegExpExecArray | null => {
    unit.lastIndex = at;
    const found = unit.exec(source);
    if (found) at = unit.lastIndex;
    return found;
  };
  const skip = (character: string): boolean => {
    if (source[at] !== character) return false;
    at++;
    return true;
  };

  /** What stands between the brackets of the set that starts here, if one does. */
  const set = (): string | undefined => {
    if (source[at] !== "[") return undefined;
    let end = at + 1;
    while (end < source.length && source[end] !== "]") end += source[end] === "\\" ? 2 : 1;
    const inside = source.slice(at + 1, end);
    at = end + 1;
    return inside;
  };

  /** One unit without its quantifier: a character, a class or a group. */
  const atom = (): { literals: number; exact: boolean } => {
    const open = take(UNIT.group);
    if (open) {
      const inner = alternatives();
      skip(")");
      // A lookaround holds no characters of its own; it can only narrow.
      if (/^\(\?<?[=!]/.test(open[0])) return { literals: 0, exact: true };
      return {
        literals: Math.min(...inner.map((part) => part.literals)),
        exact: inner.every((part) => part.exact),
      };
    }
    const choices = set();
    if (choices !== undefined) {
      // `[Gg]` is a spelling of one letter; a range, a negation or a longer set is a choice.
      const few = /^(?!\^)(?:[^\\-]|\\[^A-Za-z0-9]){1,2}$/.test(choices);
      return { literals: few ? 1 : 0, exact: few };
    }
    if (take(UNIT.boundary)) return { literals: 0, exact: true };
    if (take(UNIT.escaped)) return { literals: 1, exact: true };
    // A class such as `\w`, a back reference, or an escape this does not know.
    if (take(UNIT.choice)) return { literals: 0, exact: false };
    at++;
    return { literals: 1, exact: true };
  };

  const alternatives = (): Part[] => {
    const parts: Part[] = [{ literals: 0, exact: true, from: false, to: false }];
    let first = true;
    while (at < source.length && source[at] !== ")") {
      const part = parts[parts.length - 1]!;
      if (skip("|")) {
        parts.push({ literals: 0, exact: true, from: false, to: false });
        first = true;
        continue;
      }
      if (skip("^")) {
        if (first) part.from = true;
        first = false;
        continue;
      }
      first = false;
      if (skip("$")) {
        part.to = true;
        continue;
      }
      part.to = false;
      const { literals, exact } = atom();
      const times = take(UNIT.times);
      const least = times === null ? 1 : times[1] !== undefined ? (times[1] === "+" ? 1 : 0) : Number(times[2]);
      const bounded = times === null || times[1] === "?" || (times[1] === undefined && !(times[3] && !times[4]));
      part.literals += literals * Math.min(least, TITLE_LITERALS_MIN);
      part.exact &&= exact && bounded;
    }
    return parts;
  };
  return alternatives();
}
