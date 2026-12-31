/**
 * The top-level surfaces from docs/design/10-information-architecture.md, in sidebar
 * order — read from `@orrery/design`, never re-declared here.
 *
 * The order, the word and the glyph are `packages/design/semantics.json`'s (#261). What is
 * this module's is the one thing the design system has no opinion about: which digit the
 * `⌘<n>` shortcut uses, which is the position in that same order, 1-indexed. There are nine
 * digits, so the tenth surface has none (`⌘0` resets the zoom).
 */
import { SURFACE_IDS, SURFACE_PRESENTATION, type SurfaceId } from "@orrery/design";
import { EVALS_SUITES_LIST_METHOD, MEMORY_LIST_METHOD, UI_VIEWS_LIST_METHOD } from "@orrery/protocol";

export type { SurfaceId };

export interface SurfaceDef {
  id: SurfaceId;
  /** The nav label, and the accessible name that stays on when the rail collapses. */
  label: string;
  /** Digit key for the ⌘<n> shortcut, matching the design doc's 1-indexing. Absent past the ninth. */
  shortcut?: number;
  /**
   * Shown beside the label, and the whole of the navigation below the sidebar breakpoint
   * where `.orrery-nav__label` is hidden. Designed in `semantics.json` and bundled in the
   * symbol face (`tools/font-build/build-fonts.js`), so it is the same drawing on every
   * platform. It is `aria-hidden`; the label is what a screen reader says either way.
   */
  glyph: string;
  /**
   * The daemon method the surface exists for. Absent, the surface is always in the rail. Present,
   * it is in the rail, has its `⌘<n>` and is in the palette only while the focused daemon lists
   * the method (`surfacesFor`); an app talking to a daemon that does not is the app without it.
   */
  requires?: string;
}

/**
 * The surfaces a daemon has to offer. Views (#1971) is behind the daemon's incubating `agent-ui`
 * flag, Evals (#2475) behind `evals` and Memory (#1407) behind the experimental `project-memory`.
 * With a flag off its methods are not in `hello.methods`, so with all off the app has the surfaces
 * it always had.
 */
const REQUIRES: Partial<Record<SurfaceId, string>> = {
  views: UI_VIEWS_LIST_METHOD,
  evals: EVALS_SUITES_LIST_METHOD,
  memory: MEMORY_LIST_METHOD,
};

/** Every surface the design system names, whether or not this daemon offers it. */
export const SURFACES: readonly SurfaceDef[] = SURFACE_IDS.map((id, index) => ({
  id,
  label: SURFACE_PRESENTATION[id].word,
  ...(index < 9 ? { shortcut: index + 1 } : {}),
  glyph: SURFACE_PRESENTATION[id].glyph,
  ...(REQUIRES[id] === undefined ? {} : { requires: REQUIRES[id] }),
}));

/** The surfaces every daemon has: what the rail shows before any daemon has said what it lists. */
export const ALWAYS_SURFACES: readonly SurfaceDef[] = SURFACES.filter((surface) => surface.requires === undefined);

/**
 * The surfaces to show against a daemon that lists `methods`. A surface that requires a method
 * is shown only when the list names it: unlike a control (`methodPresent`), there is no fallback
 * to a capability for a daemon too old to list its methods, because such a daemon has no views.
 * The list survives a disconnect (it is what the last handshake said), so the surface stays
 * while its daemon is away and shows what it last knew.
 *
 * Answers one stable array for each set of surfaces, so a caller that depends on the result does not
 * re-run on every snapshot.
 */
export function surfacesFor(methods: readonly string[]): readonly SurfaceDef[] {
  const shown = SURFACES.filter((surface) => surface.requires === undefined || methods.includes(surface.requires));
  if (shown.length === SURFACES.length) return SURFACES;
  if (shown.length === ALWAYS_SURFACES.length) return ALWAYS_SURFACES;
  const key = shown.map((surface) => surface.id).join(" ");
  const held = PARTIAL.get(key) ?? shown;
  PARTIAL.set(key, held);
  return held;
}

/** The rails with some of the optional surfaces and not others, each made once. */
const PARTIAL = new Map<string, readonly SurfaceDef[]>();
