/**
 * Text helpers for service URLs that do a fixed amount of work per character (#1314). A regular expression such as
 * `/\/+$/` retries its match at every slash of a long run of slashes, so its time grows with the square of the
 * input's length; these walk the string once. They change nothing but what they say: no parsing, no case or
 * percent-encoding changes, so an endpoint keeps the identity it was configured with.
 */

const SLASH = 0x2f;

/** `value` without the `/` characters at its end; the same string when it has none. Linear in `value`'s length. */
export function withoutTrailingSlashes(value: string): string {
  let end = value.length;
  while (end > 0 && value.charCodeAt(end - 1) === SLASH) end--;
  return end === value.length ? value : value.slice(0, end);
}
