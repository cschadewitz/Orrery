/**
 * App preferences: the theme, the density of each surface, and the pane boundaries somebody
 * has dragged.
 *
 * They are on the Config surface because there is no settings screen separate from Config
 * — "one place to look" (docs/design/10-information-architecture.md) — and they are a
 * section of their own, labelled, because they are not Orrery's configuration at all. They
 * are about the person using this app, they live in a file under the Electron user-data
 * directory, and a workspace cloned onto another machine takes none of them with it.
 *
 * **They save immediately and have no draft.** The save bar exists because writing
 * `orrery.config.yaml` is a change to how the workspace runs, worth validating and worth
 * being able to discard. Choosing a dark theme is not that: it is a thing a person does to
 * their own window and sees happen. A Save button here would imply the choice had not taken
 * effect, while it plainly had.
 *
 * **This is the one place the notification tiers (#162) are set (#1359).** The Attention side
 * of the app shows what is waiting; whether each tier also raises a desktop notification is a
 * preference of the person's, so it is chosen here and nowhere else. The escalation delay
 * (`unfocusedEscalationMs`) stays in the file only.
 *
 * **One Density for the whole app (#1359).** Seven identical rows, one per surface, were a list
 * nobody reads. The control sets every surface at once and reads "Mixed" while the surfaces
 * differ, which the per-surface shortcut can still make them do.
 *
 * **Automatic updates is the same switch as the palette's row** (#566): both read the updater's
 * state and write `updates.automatic`, so they cannot disagree. It is absent where the updater
 * is, as the palette row is.
 *
 * **Space for files from other machines** (#2546) is `file-space.tsx`, there only with the
 * incubating `remote-files` flag.
 *
 * **The pane widths are listed because they are the one a person can set by accident (#280).**
 * A theme and a density are chosen from a menu; a drag is a drag, and the only other way back
 * to the design's default is `Enter` or a double-click on the boundary itself, which nobody
 * has been told. So a window that opens with a 400px sidebar and no memory of having done it
 * has somewhere to look. Two rules the list follows: **a boundary at its default is not
 * listed**, because five rows all reading "default" would be five rows saying nothing; and
 * **restore is a deletion**, not a write of the token's value, because `panes` holds only what
 * somebody chose and absent is what "default" means (#276).
 */
import { useEffect, useReducer, useState, type JSX } from "react";
import type { Density } from "@orrery/design";
import { THEME_PREFERENCES, type ThemePreference } from "../../../src/preferences/schema.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useAppearance } from "../appearance-context.js";
import { PANE_BOUNDARIES, PANE_IDS } from "../panes.js";
import { Button, ConfigField, Menu, Text } from "../ui/index.js";
import { shortcutLabel } from "../keyboard-map.js";
import { FileSpace } from "./file-space.js";

/** The surfaces a density is remembered for — `data-surface`'s ids, in sidebar order. */
export interface PreferencesSectionProps {
  surfaces: readonly { id: string; label: string }[];
}

const DENSITIES: readonly Density[] = ["comfortable", "compact"];

/** The three notification tiers, in the order of the tier table (docs/design/20-attention-and-gates.md). */
const ALERT_TIERS = [
  { id: "permission", label: "Notify on permission asks", help: "An agent is held until you answer. On by default." },
  { id: "gate", label: "Notify on waiting gates", help: "A run waits for your decision. Off by default." },
  { id: "failure", label: "Notify on failed runs", help: "Once, when the run fails. Off by default." },
] as const;

/**
 * Whether this run of the app has the experimental `tailnet-hosts` feature on: main decides at
 * start (from these preferences), and the bridge offers its tailnet methods only then.
 */
const tailnetHostsRunning = typeof window !== "undefined" && window.orrery?.remotes?.enrollFromTailnet !== undefined;

export function PreferencesSection({ surfaces }: PreferencesSectionProps): JSX.Element {
  const appearance = useAppearance();
  const announce = useAnnounce();
  const updates = useUpdateState();
  /* Read on every render rather than snapshotted once: `⌘⇧L` and `⌘⇧D` change the same
     preferences from the keyboard map, a splitter changes one from the boundary itself, and
     a copy taken at mount would leave this section showing "light" under a dark window. The
     re-render comes from `useAppearanceChanges`. */
  const preferences = appearance.preferences();
  useAppearanceChanges();
  /* As main reads them (`tailnetHttpsEnabled`): opting in to Tailnet hosts brings HTTPS along
     until it is turned off by name. */
  const httpsChoice = preferences.experimental?.["tailnet-https"];
  const httpsInherited = httpsChoice === undefined && preferences.experimental?.["tailnet-hosts"] === true;
  const httpsOn = httpsChoice === true || httpsInherited;

  const choose = (patch: Parameters<typeof appearance.set>[0]): void => appearance.set(patch);

  return (
    <section className="orrery-config__section" aria-label="App preferences">
      <Text style="heading" as="h2">
        App
      </Text>
      {/* One line (#1366): where these live, and that there is nothing to save. */}
      <Text style="caption">
        Kept by this app, not in orrery.config.yaml. They take effect as you choose them; there is nothing to save.
      </Text>

      {/* No `onShowRaw`: a preference has a key and no document on this screen to show it
          in, and a **raw** button that did nothing would be worse than none. */}
      <ConfigField
        label="Theme"
        path="theme"
        help={`System follows the operating system. ${shortcutLabel("Mod+Shift+L", window.orrery.platform)} cycles the three.`}
      >
        {(control) => (
          <Menu
            label={`Theme, currently ${preferences.theme}`}
            items={THEME_PREFERENCES.map((theme) => ({ id: theme, label: theme }))}
            onChoose={(item) => choose({ theme: item.id as ThemePreference })}
            triggerClassName="orrery-input"
            /* On the trigger, not on a `<span>`: the button is the control this field
               labels, and ids on a span wire the label to nothing. */
            triggerProps={control}
          >
            {preferences.theme}
          </Menu>
        )}
      </ConfigField>

      <ConfigField
        label="Density"
        path="density"
        help={`Compact fits more rows on the screen; nothing else changes. Sets every surface. ${shortcutLabel("Mod+Shift+D", window.orrery.platform)} toggles the focused surface on its own.`}
      >
        {(control) => (
          <Menu
            label={`Density, currently ${sharedDensity(surfaces, preferences.density)}`}
            items={DENSITIES.map((density) => ({ id: density, label: density }))}
            onChoose={(item) =>
              choose({ density: Object.fromEntries(surfaces.map((surface) => [surface.id, item.id as Density])) })
            }
            triggerClassName="orrery-input"
            triggerProps={control}
          >
            {sharedDensity(surfaces, preferences.density)}
          </Menu>
        )}
      </ConfigField>

      {updates.phase !== "unavailable" && updates.automatic !== undefined && (
        <ConfigField
          label="Automatic updates"
          path="updates.automatic"
          help="On, the app checks, downloads and installs updates by itself, and restarts only while nothing is running."
        >
          {(control) => (
            <Button
              {...control}
              aria-pressed={updates.automatic === true}
              onClick={() => {
                const automatic = updates.automatic !== true;
                void window.orrery.preferences.write({ updates: { automatic } }).then((result) => {
                  if (!result.ok) announce(result.error.message);
                  else announce(automatic ? "Automatic updates are on" : "Automatic updates are off");
                });
              }}
            >
              {/* The word, never the colour alone (RULES.md rule 4's reasoning). */}
              {updates.automatic ? "On" : "Off"}
            </Button>
          )}
        </ConfigField>
      )}

      <FileSpace
        cacheBytes={preferences.files?.cacheBytes}
        onChoose={(cacheBytes) => choose({ files: { cacheBytes } })}
      />

      <ConfigField
        label="Tailnet hosts (experimental)"
        path="experimental.tailnet-hosts"
        help={
          (preferences.experimental?.["tailnet-hosts"] === true) === tailnetHostsRunning
            ? "Lists the machines on your own Tailscale tailnet in Add a machine, and sets them up, signs in their agents and adds them to your workspace from here. Takes effect when the app restarts."
            : "Restart the app for this to take effect."
        }
      >
        {(control) => (
          <Button
            {...control}
            aria-pressed={preferences.experimental?.["tailnet-hosts"] === true}
            onClick={() =>
              choose({ experimental: { "tailnet-hosts": preferences.experimental?.["tailnet-hosts"] !== true } })
            }
          >
            {preferences.experimental?.["tailnet-hosts"] === true ? "On" : "Off"}
          </Button>
        )}
      </ConfigField>

      <ConfigField
        label="Tailnet HTTPS (experimental)"
        path="experimental.tailnet-https"
        help={
          httpsInherited
            ? "On because Tailnet hosts is on. Saves HTTPS connections to a daemon behind tailscale serve in the connection dialog. Turn it off here to keep only Tailnet hosts. Takes effect when the app restarts. ORRERY_EXPERIMENTAL can still turn it on for one launch."
            : "Saves HTTPS connections to a daemon behind tailscale serve in the connection dialog. Takes effect when the app restarts."
        }
      >
        {(control) => (
          <Button
            {...control}
            aria-pressed={httpsOn}
            onClick={() => choose({ experimental: { "tailnet-https": !httpsOn } })}
          >
            {httpsOn ? "On" : "Off"}
          </Button>
        )}
      </ConfigField>

      {ALERT_TIERS.map((tier) => (
        <ConfigField key={tier.id} label={tier.label} path={`alerts.${tier.id}`} help={tier.help}>
          {(control) => (
            <Button
              {...control}
              aria-pressed={preferences.alerts[tier.id]}
              onClick={() => choose({ alerts: { [tier.id]: !preferences.alerts[tier.id] } })}
            >
              {preferences.alerts[tier.id] ? "On" : "Off"}
            </Button>
          )}
        </ConfigField>
      ))}

      <ConfigField label="Layout" path="panes" help="Puts every pane you have dragged back to its default size.">
        {(control) => {
          const dragged = PANE_IDS.filter((id) => preferences.panes[id] !== undefined);
          return (
            <Button
              {...control}
              disabled={dragged.length === 0}
              disabledReason="Every pane is at its default size."
              onClick={() => {
                choose({ panes: Object.fromEntries(dragged.map((id) => [id, null])) });
                announce("Every pane is back to its default size.");
              }}
            >
              Reset layout
            </Button>
          );
        }}
      </ConfigField>

      {/* A map over the registry rather than a second list of boundaries: a boundary added to
          `panes.ts` is listed here the day it is added, and one removed stops being. */}
      {PANE_IDS.filter((id) => preferences.panes[id] !== undefined).map((id) => (
        <ConfigField
          key={id}
          label={`${PANE_BOUNDARIES[id].label} size`}
          path={`panes.${id}`}
          help="Dragged from its default. Enter or a double-click on the boundary itself does the same thing."
        >
          {(control) => (
            <span className="orrery-config__pane-size">
              <Text style="mono-id">{paneSizeLabel(id, preferences.panes[id]!)}</Text>
              {/* Named in full rather than by the word on it: the field's label is what the
                  row is *about*, and "Restore" alone out of a list of commands says which
                  nothing. `aria-label` out-ranks the label the field wires up, which is the
                  right way round here — the control is an action, not the value. */}
              <Button
                size="sm"
                aria-label={`Restore the ${PANE_BOUNDARIES[id].label.toLowerCase()}`}
                onClick={() => {
                  choose({ panes: { [id]: null } });
                  announce(`${PANE_BOUNDARIES[id].label} back to its default size.`);
                }}
                {...control}
              >
                Restore
              </Button>
            </span>
          )}
        </ConfigField>
      ))}
    </section>
  );
}

/** The density every surface shares, or "Mixed" while they differ (#1359). Unset reads as the default. */
export function sharedDensity(
  surfaces: readonly { id: string }[],
  density: Readonly<Record<string, Density>>,
): Density | "Mixed" {
  const chosen = new Set(surfaces.map((surface) => density[surface.id] ?? "comfortable"));
  return chosen.size === 1 ? [...chosen][0]! : "Mixed";
}

/** The updater's state, which the title bar's control and the palette row read too. */
function useUpdateState(): ReturnType<typeof window.orrery.updates.read> {
  const [state, setState] = useState(() => window.orrery.updates.read());
  useEffect(() => window.orrery.updates.subscribe(setState), []);
  return state;
}

/**
 * What a remembered size reads as. Two shapes, because there are two (#281): a column
 * boundary is a length and says so in px, and the stacked one is a ratio of its column and
 * says *that* — reporting a fraction as a px count would be inventing a window height, which
 * is the whole reason it is not stored as one.
 */
function paneSizeLabel(id: (typeof PANE_IDS)[number], size: number): string {
  return PANE_BOUNDARIES[id].size === "fraction" ? `${Math.round(size * 100)}% of its column` : `${size}px`;
}

/**
 * Re-render when the appearance changes from anywhere else — the two shortcuts, `⌘⇧L` and
 * `⌘⇧D`, a `PaneSplitter` being dragged, or the palette's restore.
 *
 * Two sources, for two kinds of change. `data-theme` and `data-density` land **on the
 * document**, so watching the attributes reads the same truth the CSS does rather than a
 * second notion of it — including a change made by something that never went through
 * `Appearance`. A pane size lands on a custom property on one container elsewhere in the
 * tree, which is not something this section can watch and not something the document
 * records; `appearance.subscribe` is what says a drag happened (#280).
 */
function useAppearanceChanges(): void {
  const appearance = useAppearance();
  const [, bump] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    const observer = new MutationObserver(() => bump());
    observer.observe(document.documentElement, {
      attributes: true,
      subtree: true,
      attributeFilter: ["data-theme", "data-density"],
    });
    return () => observer.disconnect();
  }, []);
  useEffect(() => appearance.subscribe(() => bump()), [appearance]);
}
