/**
 * Hooks (#1942, experimental flag `hooks`; docs/hooks.md "The `http` handler's contract"): where an
 * `http` hook may post. Pure and node-free; checked when a configuration is validated or loaded
 * (`OrreryConfigSchema`, `hookLoadIssues`) and again by the runner at every send.
 *
 * A hook's URL is allowed only when all of these hold:
 *
 * - it parses as a URL and names no user or password (a credential in a URL would end up wherever
 *   URLs are shown; a header that names a secret is the way to send one);
 * - its scheme is `https`, or `http` with a loopback host: `localhost`, an address in 127.0.0.0/8
 *   or `[::1]`, as the URL standard writes the host (so `127.1` is `127.0.0.1`). The runner also
 *   refuses a plain-`http` connection whose peer is not a loopback address;
 * - it matches an entry of `hooks.http.allowedUrls`. Nothing is allowed when the list is absent or
 *   empty.
 *
 * Matching an entry: the entry is `<scheme>://<authority><rest>`. The schemes must be equal. The
 * authority is matched against the URL's host and port as the URL standard writes them (lower
 * case, the default port left out), and `<rest>` (`/` when empty) against the URL's path and
 * query as the URL standard writes them (dot segments resolved, characters escaped); the fragment,
 * which is never sent, is not compared. In each part `*` stands for any run of characters,
 * including none, and every other character stands for itself; a part without `*` must be equal.
 * The two parts are matched separately, so a `*` in the authority can never reach into the path
 * and one in the path can never change the host.
 */

/** Why a URL may not be posted to, by fixed code. */
export type HookHttpUrlRefusal = "invalid" | "credentials" | "scheme" | "not-allowed";

const REFUSALS: Readonly<Record<HookHttpUrlRefusal, string>> = {
  invalid: "the URL does not parse",
  credentials: "a URL may not carry a user or password; send a credential in a header that names a secret",
  scheme: "the URL must be https, or http to a loopback host (localhost, 127.0.0.0/8, [::1])",
  "not-allowed": "the URL matches no entry of hooks.http.allowedUrls (nothing is allowed by default)",
};

/** The fixed text for a refusal; never the URL. */
export function hookHttpUrlMessage(refusal: HookHttpUrlRefusal): string {
  return REFUSALS[refusal];
}

/** Whether `hostname` (as `URL.hostname` writes it) is a loopback host. */
export function isHookLoopbackHost(hostname: string): boolean {
  if (hostname === "localhost" || hostname === "[::1]") return true;
  const octets = /^127\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(hostname);
  return octets !== null && octets.slice(1).every((octet) => Number(octet) <= 255);
}

/** Whether `address` (a socket's peer address) is a loopback address. */
export function isHookLoopbackAddress(address: string | undefined): boolean {
  if (address === undefined) return false;
  if (address === "::1") return true;
  const v4 = address.startsWith("::ffff:") ? address.slice("::ffff:".length) : address;
  return isHookLoopbackHost(v4) && v4 !== "localhost";
}

/**
 * `*` as any run of characters, everything else literal. Linear in the text for each star:
 * no regular expression, so no backtracking on a long pattern.
 */
function globMatches(pattern: string, text: string): boolean {
  let p = 0;
  let t = 0;
  let star = -1;
  let mark = 0;
  while (t < text.length) {
    if (p < pattern.length && pattern[p] !== "*" && pattern[p] === text[t]) {
      p++;
      t++;
    } else if (p < pattern.length && pattern[p] === "*") {
      star = p++;
      mark = t;
    } else if (star !== -1) {
      p = star + 1;
      t = ++mark;
    } else return false;
  }
  while (p < pattern.length && pattern[p] === "*") p++;
  return p === pattern.length;
}

/** An entry's scheme, authority and the rest, split without a regular expression (linear time). */
function entryParts(entry: string): [scheme: string, authority: string, rest: string] | undefined {
  const scheme = entry.startsWith("https://") ? "https" : entry.startsWith("http://") ? "http" : undefined;
  if (scheme === undefined) return undefined;
  const start = scheme.length + 3;
  let end = start;
  while (end < entry.length && entry[end] !== "/" && entry[end] !== "?" && entry[end] !== "#") end++;
  return [scheme, entry.slice(start, end), entry.slice(end)];
}

/** Whether `url` (parsed) matches one allow-list entry. An entry that does not parse matches nothing. */
function entryMatches(entry: string, url: URL): boolean {
  const parts = entryParts(entry);
  if (!parts) return false;
  const [scheme, rawAuthority, rawRest] = parts;
  if (`${scheme}:` !== url.protocol) return false;
  let authority = rawAuthority.toLowerCase();
  if (!authority.includes("*")) {
    // Written the way the URL standard writes a host, so `HOST:443` equals `host`.
    try {
      authority = new URL(`${scheme}://${rawAuthority}/`).host;
    } catch {
      return false;
    }
  }
  if (authority === "" || /[@\s]/.test(authority)) return false;
  const hash = rawRest.indexOf("#");
  const rest = rawRest === "" ? "/" : hash === -1 ? rawRest : rawRest.slice(0, hash);
  return globMatches(authority, url.host) && globMatches(rest, `${url.pathname}${url.search}`);
}

/** Why `url` may not be posted to under `allowedUrls`, or `undefined` when it may. */
export function hookHttpUrlRefusal(
  url: string,
  allowedUrls: readonly string[] | undefined,
): HookHttpUrlRefusal | undefined {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return "invalid";
  }
  if (parsed.username !== "" || parsed.password !== "") return "credentials";
  if (parsed.protocol !== "https:" && !(parsed.protocol === "http:" && isHookLoopbackHost(parsed.hostname)))
    return "scheme";
  if (!(allowedUrls ?? []).some((entry) => entryMatches(entry, parsed))) return "not-allowed";
  return undefined;
}
