/**
 * The Codex native builds Orrery verified for the app-server driver (#1167), by version, then by
 * `<platform>-<arch>`: a copy of `CODEX_VERIFIED_IMAGES` in `@orrery/agents`, which the app does
 * not depend on. `tools/test/codex-pins-1167.test.js` fails when the two differ.
 */
export const CODEX_PINNED_IMAGES: Readonly<Record<string, Readonly<Record<string, string>>>> = Object.freeze({
  "0.180.0": Object.freeze({
    "linux-x64": "046cfe6da4cb02263537141873d63f8a7b457062aabc4a47d99a08c37ccec51b",
  }),
});

/** The pinned Codex version whose image on `target` has digest `sha256`, or undefined. */
export function pinnedCodexVersion(
  sha256: string,
  target: string,
  pins: Readonly<Record<string, Readonly<Record<string, string>>>> = CODEX_PINNED_IMAGES,
): string | undefined {
  for (const [version, images] of Object.entries(pins)) if (images[target] === sha256) return version;
  return undefined;
}
