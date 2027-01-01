/**
 * The primitive preview — `#preview` in a dev build, and the review surface for the rest
 * of the desktop-app milestone.
 *
 * Every primitive, both themes, side by side, driven by the design system's own lists
 * (`RUN_STATUSES`, `SCHEDULE_CLASSES`, `STATE_VIEW_KINDS`, `THEMES`) rather than by a copy
 * of them here. That is the whole point: add a status to semantics.json and it appears on
 * this page without anyone editing it, which is also how a missing glyph or an unreadable
 * pairing gets noticed before it reaches a screen.
 *
 * It is dev-only — `routes.tsx` only imports it under `import.meta.env.DEV`, so the branch
 * and its dynamic import are dead code in a production build and never reach the bundle.
 */
import { useState, type JSX, type ReactNode } from "react";
import {
  CHROME_GLYPHS,
  CONNECTION_PRESENTATION,
  RUN_STATUSES,
  SCHEDULE_CLASSES,
  STATE_VIEW_KINDS,
  THEMES,
  type ConnectionState,
  type ThemeId,
} from "@orrery/design";
import {
  Button,
  CanvasControls,
  Card,
  Chip,
  ConfigField,
  ConnectionIndicator,
  Duration,
  GraphMinimap,
  KeyValueList,
  MachineText,
  Menu,
  ObjectHeader,
  ObjectId,
  REST,
  ScheduleBadge,
  StateView,
  StatusChip,
  StatusDot,
  Text,
  Time,
  Well,
  ZOOM_MAX,
  ZOOM_MIN,
  ZOOM_STOPS,
  counted,
  idText,
  textClass,
  unit,
  type CanvasView,
  type MenuItem,
  type MinimapNode,
  type TrailMeasurer,
} from "../ui/index.js";
import { ONE_OFF_ACTION_EXAMPLE, readOneOffCard } from "@orrery/protocol";
import { OneOffFacts } from "../coordinator/one-off-facts.js";
import { DraftBar } from "../config/draft-bar.js";
import type { LayoutDirection } from "../workflow/layout.js";
/* The armed row is the claims list's, not a primitive (component-api.d.ts, "Confirming in
   place"), so its picture below is drawn with that surface's own classes. */
import "../agents/agents.css";
import "../coordinator/coordinator.css";
import "./preview.css";
import { FileStates } from "./file-states.js";
import { ViewFixtures } from "./view-fixtures.js";
import { ViewPrimitives } from "./view-primitives.js";

/* Derived, never re-declared: the design system owns the list of states. */
const CONNECTION_STATES = Object.keys(CONNECTION_PRESENTATION) as ConnectionState[];

/* Fixed instants, so two themes render identical text and a screenshot diff is signal. */
const STARTED = new Date(Date.now() - 4 * 60 * 1000 - 12 * 1000);
const LAST_EVENT = new Date(Date.now() - 6 * 60 * 1000);

const ONE_OFF = readOneOffCard(ONE_OFF_ACTION_EXAMPLE);

export function Preview(): JSX.Element {
  return (
    <div className="preview">
      <header className="preview__head">
        <Text style="title" as="h1">
          Primitives
        </Text>
        <Text style="caption">
          Both themes, every component, from the design system&rsquo;s own lists. The type scale and the bundled glyphs
          are at <a href="#type">#type</a>. Daemon resource fixtures are at <a href="#resources">#resources</a>.
        </Text>
      </header>
      <div className="preview__themes">
        {THEMES.map((theme) => (
          <ThemeColumn key={theme} theme={theme} />
        ))}
      </div>
    </div>
  );
}

export default Preview;

function ThemeColumn({ theme }: { theme: ThemeId }): JSX.Element {
  return (
    <section className="preview__theme orrery-surface" data-theme={theme} aria-label={`${theme} theme`}>
      <Text style="eyebrow">{theme}</Text>

      <Section title="Type styles">
        <div className="preview__stack">
          <Text style="display">Display — a number that owns a screen</Text>
          <Text style="title">Title — the object you are looking at</Text>
          <Text style="heading">Heading — a group within a pane</Text>
          <Text style="body">Body — prose a person wrote.</Text>
          <Text style="body-strong">Body strong — the one clause that matters.</Text>
          <Text style="label">Label — a control&rsquo;s name</Text>
          <Text style="caption">Caption — recency and asides</Text>
          <Text style="eyebrow">Eyebrow — a kicker</Text>
          <Text style="mono-id">mono-id — 7f3a2c9e</Text>
          <Text style="mono-body">mono-body — steps.build.agent</Text>
          <Text style="mono-log">mono-log — npm run build exited 1</Text>
        </div>
      </Section>

      <Section title="Run statuses">
        <div className="preview__row">
          {RUN_STATUSES.map((status) => (
            <StatusChip key={status} status={status} />
          ))}
        </div>
        <div className="preview__row">
          {RUN_STATUSES.map((status) => (
            <StatusChip key={status} status={status} glyphOnly />
          ))}
        </div>
        <div className="preview__row">
          {RUN_STATUSES.map((status) => (
            <StatusDot key={status} status={status} label={status} />
          ))}
          <StatusChip status="failed" label="failed ×3" />
        </div>
        {/* `aligned`, the column a list of statuses forms: every chip at the longest word's
            width, so the glyphs line up down the list. */}
        <div className="preview__stack">
          {RUN_STATUSES.map((status) => (
            <StatusChip key={status} status={status} aligned />
          ))}
          <StatusChip status="failed" label="failed ×3" aligned />
        </div>
      </Section>

      <Section title="Schedule classes">
        {/* The schedule column: each mark at the aligned badge's width, a settled item's
            outcome chip at the same width, and the why beside each — never inside the tint —
            so every why starts at one edge. */}
        <div className="preview__stack">
          {SCHEDULE_CLASSES.map((classification) => (
            <span key={classification}>
              <ScheduleBadge classification={classification} onExplain={noop} aligned />
            </span>
          ))}
          <span>
            <StatusChip status="succeeded" aligned="schedule" />
            <button type="button" className={`orrery-badge__why ${textClass("caption")}`} onClick={noop}>
              why
            </button>
          </span>
        </div>
      </Section>

      <Section title="Object ids">
        {/* A name and its faint token; a token alone, where nothing has a name; and the
            verbatim form a detail pane prints, with the tail lifted out of it. */}
        <div className="preview__stack">
          <ObjectId id="wi_01M4M899VKJZRZSBHNDY5M579G" name="Database schema" />
          <ObjectId id="run_cae154fb-f778-47ba-ae71-bb4df6bb09e1" name="Export invoices as CSV" />
          <ObjectId id="req_01M4M896DER1YQSTMV3G5BNH42" />
          {/* On a crumb: always faint, after the name and the type label. */}
          <span className={textClass("label")}>
            Database schema <span className={textClass("eyebrow")}>RUN</span>{" "}
            <ObjectId id="run_01M4M8A1WDAQMMX98Q6KJH7X8P" variant="header" />
          </span>
          <ObjectId id="run_01M4M8A1WDAQMMX98Q6KJH7X8P" variant="full" />
        </div>
      </Section>

      <Section title="Connection">
        <div className="preview__stack">
          {CONNECTION_STATES.map((state) => (
            <ConnectionIndicator
              key={state}
              state={state}
              since={state === "reconnecting" ? STARTED : LAST_EVENT}
              eventCursor={4821}
              versions={{ app: "0.2.0", daemon: "0.3.0" }}
            />
          ))}
        </div>
      </Section>

      <Section title="Controls">
        <div className="preview__row">
          <Button>Default</Button>
          <Button tone="primary">Primary</Button>
          {/* The danger tone is the control that commits an act with no way back, led by its
              glyph — never a control at rest (RULES.md rule 17). */}
          <Button tone="danger">{`${CHROME_GLYPHS.danger} Confirm release`}</Button>
          <Button tone="ghost">Ghost</Button>
          <Button size="sm">Small</Button>
          <Button size="lg">Large</Button>
          <Button disabled disabledReason="Disconnected from the daemon">
            Disabled
          </Button>
        </div>
        <div className="preview__row">
          <Chip>plan</Chip>
          <Chip glyph="⌘">Command palette</Chip>
          <Chip>attempt 2 of 3</Chip>
        </div>
      </Section>

      <Section title="Time">
        <div className="preview__row">
          <Duration ms={412} />
          <Duration ms={4200} />
          <Duration ms={42_000} />
          <Duration ms={4_320_000} />
          <Duration ms={97_200_000} />
          <Duration since={STARTED} />
        </div>
        <div className="preview__stack">
          <Time at={LAST_EVENT} />
          <Time at={LAST_EVENT} show="absolute" />
          <Time at={LAST_EVENT} show="relative" />
        </div>
      </Section>

      <Section title="Surfaces">
        <Card tone="gate" eyebrow="Gate · waiting 4m">
          <p className={`orrery-card__q ${textClass("body-strong")}`}>
            Ship the migration behind a flag, or hold for review?
          </p>
          <p className={`orrery-card__sub ${textClass("caption")}`}>
            <ObjectId id="run_01M4M8A1WDAQMMX98Q6KJH7X8P" name="Database schema" />
          </p>
          <div className="orrery-card__options">
            <Button tone="primary">Ship behind a flag</Button>
            <Button>Hold for review</Button>
          </div>
        </Card>
        <Well label="Handshake result">{'{\n  "protocol": "1.0",\n  "daemon": "0.3.0"\n}'}</Well>
      </Section>

      <Section title="Names and values">
        <KeyValueList values={NAMES_AND_VALUES} withheld={["apiToken"]} />
      </Section>

      <Section title="Config field">
        <ConfigField
          label="Daemon URL"
          path="daemon.url"
          help="Where the app attaches. ORRERY_DAEMON_URL overrides it."
          onShowRaw={noop}
        >
          {(control) => (
            <input className={`orrery-input ${textClass("mono-body")}`} defaultValue="127.0.0.1:6722" {...control} />
          )}
        </ConfigField>
        <ConfigField label="Max attempts" path="engine.retries.max" error="Must be a whole number." onShowRaw={noop}>
          {(control) => (
            <input
              className={`orrery-input ${textClass("mono-body")} orrery-input--invalid`}
              defaultValue="two"
              {...control}
            />
          )}
        </ConfigField>
      </Section>

      <Section title="Object header">
        <div className="preview__pane">
          <ObjectHeaderDemo />
        </div>
        {/* The same trail in a pane too narrow for it: the middle folds into `…`, nearest the
            root first, and the root and the current crumb stay. The widths are injected so the
            gallery folds at any window size, as the elision tests do. */}
        <div className="preview__pane">
          <ObjectHeaderDemo measure={NARROW_TRAIL} />
        </div>
      </Section>

      <Section title="Menus">
        {/* A real `Menu` (press it), and the same items drawn open with the menu's own classes,
            so each theme shows every kind of item at once: a counterpart with its one-word
            `hint`, a run named by its `labelId` token, machine text as `hintMachine` (mono,
            never uppercased), the `note` a sentence goes in, and a `danger` item, led by its
            glyph, listed last and never where focus lands. It stands on surface-raised. */}
        <div className="preview__row">
          <Menu
            label="Database schema"
            items={MENU_ITEMS}
            onChoose={noop}
            note={MENU_NOTE}
            triggerClassName={`orrery-btn orrery-btn--sm ${textClass("caption")}`}
          >
            Open the menu
          </Menu>
        </div>
        <MenuPicture />
      </Section>

      <Section title="Confirming in place">
        <ArmedRowPicture />
      </Section>

      <Section title="Text that does not fit">
        <TextThatDoesNotFit />
      </Section>

      <Section title="Graph canvas controls">
        <CanvasCornerDemo />
      </Section>

      <Section title="State views">
        {STATE_VIEW_KINDS.map((kind) => (
          <div className="preview__pane" key={kind}>
            {kind === "loading" ? (
              <StateView kind="loading" title="Loading runs" />
            ) : (
              <StateView
                kind={kind}
                title={STATE_TITLES[kind].title}
                body={STATE_TITLES[kind].body}
                action={{ label: STATE_TITLES[kind].action, onClick: noop }}
              />
            )}
          </div>
        ))}
      </Section>

      <Section title="A file of a run">
        <FileStates />
      </Section>

      <Section title="Views">
        {/* What an agent-designed view is drawn with (#1969), in the frame a view is always
            shown in: each block empty, with one row, full and with text that does not fit, at
            both densities. */}
        <ViewPrimitives />
      </Section>

      <Section title="View specs">
        {/* The spec renderer (#1970) over the protocol's fixtures: every valid spec, a binding
            in each state, the last known rows, a block from a newer Orrery, and specs that are
            refused. */}
        <ViewFixtures />
      </Section>

      <Section title="One-off workflow card">
        {/* The coordinator's approval card for a one-off workflow (#2445), over the protocol's
            example: every step type, a gate that can answer itself, and published workflows. */}
        <div className="preview__pane">
          <Card tone="gate" eyebrow="Coordinator action">
            {ONE_OFF.ok && <OneOffFacts card={ONE_OFF.card} />}
          </Card>
        </div>
      </Section>
    </section>
  );
}

/* One of each way a value is set: on the line, a block that fits, a block past the clamp (a
   browser draws Show all under it), and a value withheld. Fixed, like the instants above. */
const NAMES_AND_VALUES: Readonly<Record<string, unknown>> = {
  branch: "feat/sso",
  maxBuildAttempts: 3,
  dryRun: false,
  apiToken: "never drawn",
  workItem: { slug: "seed-rate-limit", title: "Rate-limit the login endpoint" },
  request: {
    id: "req_01M4M896DER1YQSTMV3G5BNH42",
    title: "Rate-limit the login endpoint",
    source: { kind: "cli", actor: "casey" },
    status: "open",
    createdAt: "2026-10-10T09:00:00.000Z",
    labels: ["security", "auth"],
  },
};

/* Sentence case, subject first, no exclamation marks (rule 13). Each body says what to do. */
const STATE_TITLES: Record<
  Exclude<(typeof STATE_VIEW_KINDS)[number], "loading">,
  { title: string; body: string; action: string }
> = {
  empty: {
    title: "No runs yet",
    body: "A run appears here as soon as a workflow starts. Start one from the command palette.",
    action: "Start a run",
  },
  error: {
    title: "Could not load runs",
    body: "The daemon answered, but the run list failed to parse. The daemon log has the detail.",
    action: "Retry",
  },
  disconnected: {
    title: "Disconnected from the daemon",
    body: "The last known runs are still shown, dimmed. Reconnect to see what has happened since.",
    action: "Reconnect",
  },
  "no-results": {
    title: "No runs match this filter",
    body: "Sixty-one runs are hidden by the current filter. Clearing it shows them again.",
    action: "Clear the filter",
  },
  /* The three a view's block says for itself (#1971). None retries anything, so none has an
     action in the app; the sample's is here only because this gallery gives every kind one. */
  "no-access": {
    title: "No access to this data",
    body: "Your access to this daemon does not include what this block reads.",
    action: "Open Settings",
  },
  "not-found": {
    title: "No view here matches",
    body: "It may have been deleted, or it is not one of yours.",
    action: "Show your views",
  },
  unavailable: {
    title: "Not available from this daemon",
    body: "This daemon cannot answer what this block asks. It may be older than the view.",
    action: "Show your views",
  },
};

/* A trail that needs 720px in a 420px room: two middle crumbs fold, as they would beside the
   docked panel. Natural widths in chain order (request, work item, run, step). */
const NARROW_TRAIL: TrailMeasurer = () => ({ available: 420, crumbs: [96, 200, 240, 184], elision: 24, gap: 8 });

const MENU_ITEMS: readonly MenuItem[] = [
  { id: "runs", label: "Runs that attempted this", hint: "run" },
  { id: "run", label: "Nightly build", labelId: "run_01M4M8A1WDAQMMX98Q6KJH7X8P" },
  { id: "link", label: "Copy link", hintMachine: "orrery://item/seed-rate-limit" },
  { id: "id", label: "Copy id", hintMachine: idText("wi_01M4M899VKJZRZSBHNDY5M579G") },
  { id: "release", label: "Release claim", danger: true },
];
const MENU_NOTE = "Nightly build holds this item, and another run may claim it once it is released.";

/**
 * The menu above, open, drawn with `Menu`'s own markup and classes: a gallery cannot hold a
 * real menu open in two theme columns, because an open menu takes focus.
 */
function MenuPicture(): JSX.Element {
  return (
    <div className="preview__menu">
      <ul className="orrery-menu" role="presentation">
        <li className={`orrery-menu__note ${textClass("caption")}`}>{MENU_NOTE}</li>
        {MENU_ITEMS.map((item) => (
          <li key={item.id}>
            <span
              className={`orrery-menu__item${item.danger ? " orrery-menu__item--danger" : ""} ${textClass("label")}`}
            >
              {item.danger ? (
                <span className="orrery-menu__glyph" aria-hidden="true">
                  {CHROME_GLYPHS.danger}
                </span>
              ) : null}
              {item.labelId === undefined ? (
                <span>{item.label}</span>
              ) : (
                <ObjectId id={item.labelId} name={item.label} />
              )}
              {item.hintMachine !== undefined ? (
                <MachineText text={item.hintMachine} className="orrery-menu__machine" />
              ) : item.hint === undefined ? null : (
                <span className={`orrery-menu__type ${textClass("eyebrow")}`}>{item.hint}</span>
              )}
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}

/**
 * A destructive act with no way back, confirmed on its own row: the claims list's two states
 * (`ClaimRow` in agents/agents-surface.tsx), drawn with that surface's classes because the
 * pattern is not a primitive yet. At rest the control is quiet; armed, the row's edge takes the
 * danger tone, **Keep** comes first (where focus lands), **Confirm release** commits, and the
 * row's declared second line says what releasing does.
 */
function ArmedRowPicture(): JSX.Element {
  const item = "wi_01M4M899VKJZRZSBHNDY5M579G";
  const run = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
  const consequence = `Database schema goes back to the scheduler. ${idText(run)} loses its claim on it, and another run may claim it.`;
  const row = (armed: boolean): JSX.Element => (
    <li
      className={`orrery-agents__claim${armed ? " orrery-agents__claim--note orrery-agents__claim--armed" : ""}`}
      key={String(armed)}
    >
      <span className={`orrery-agents__claim-title ${textClass("label")}`}>
        <ObjectId id={item} name="Database schema" />
      </span>
      <StatusChip status="succeeded" aligned />
      <span className={`orrery-agents__claim-run ${textClass("label")}`}>
        <ObjectId id={run} name="Nightly build" />
      </span>
      {armed ? (
        <span role="group" className="orrery-agents__claim-ask" aria-label="Release Database schema?">
          <Button size="sm">Keep</Button>
          <Button size="sm" tone="danger">
            <span className="orrery-agents__claim-glyph" aria-hidden="true">
              {CHROME_GLYPHS.danger}
            </span>
            Confirm release
          </Button>
        </span>
      ) : (
        <Button size="sm">Release</Button>
      )}
      {armed && (
        <span
          className={`orrery-agents__claim-note orrery-agents__claim-consequence ${textClass("caption")}`}
          title={consequence}
        >
          Database schema goes back to the scheduler. <MachineText text={idText(run)} /> loses its claim on it, and
          another run may claim it.
        </span>
      )}
    </li>
  );
  return <ul className="orrery-agents__claim-list">{[row(false), row(true)]}</ul>;
}

/**
 * RULES.md rule 15 at a narrow width: a save bar is one line, its count one unit and its
 * buttons whole, and its sentence is what gives way; a run of counts wraps only between them;
 * a chip and the pinned pill stay one line inside their outlines.
 */
function TextThatDoesNotFit(): JSX.Element {
  const counts = [
    `+${counted(2, "node")}`,
    unit(1, "changed"),
    unit(1, "removed"),
    counted(3, "edge"),
    counted(1, "error"),
  ];
  return (
    <div className="preview__stack">
      <div className="preview__narrow preview__narrow--bar">
        <DraftBar
          changes={4}
          busy={false}
          note="Editing a field replaces any raw text you had typed: the last edited wins."
          onValidate={noop}
          onSave={noop}
          onDiscard={noop}
          onReload={noop}
        />
      </div>
      <div className="preview__narrow">
        <Text style="caption">{counts.join(" · ")}</Text>
      </div>
      <div className="preview__narrow orrery-chips">
        <Chip>agent</Chip>
        <Chip>{`up to ${counted(3, "attempt")}`}</Chip>
        <Chip>custom:release-train</Chip>
        <span className={`orrery-pinned ${textClass("caption")}`}>
          <span aria-hidden="true">◷</span> pinned
        </span>
      </div>
    </div>
  );
}

function ObjectHeaderDemo({ measure }: { measure?: TrailMeasurer }): JSX.Element {
  const [chosen, setChosen] = useState<string | undefined>(undefined);
  return (
    <>
      <ObjectHeader
        {...(measure === undefined ? {} : { measure })}
        /* Real ids from the dev demo store: the request has no title on any read model, so
           its label is its id and the crumb draws the token; the rest lead with their names. */
        crumbs={[
          { type: "request", id: "req_01M4M896DER1YQSTMV3G5BNH42", label: "req_01M4M896DER1YQSTMV3G5BNH42" },
          { type: "item", id: "wi_01M4M899VKJZRZSBHNDY5M579G", label: "Database schema" },
          {
            type: "run",
            id: "run_01M4M8A1WDAQMMX98Q6KJH7X8P",
            label: "Database schema",
            version: "ai-sdlc v1",
            counterpartIds: { workflow: "ai-sdlc" },
          },
          { type: "step", id: "step_01M4M899NFEG7WR79H3HC6SE2Q", label: "design (attempt 2)", current: true },
        ]}
        actions={<Button size="sm">Cancel run</Button>}
        onOpen={(crumb) => setChosen(`open ${crumb.type} ${crumb.id}`)}
        onOpenCounterpart={(crumb, counterpart) => setChosen(`${crumb.id} → ${counterpart.label}`)}
      />
      <Text style="caption" as="p">
        {chosen ?? "Nothing chosen yet."}
      </Text>
    </>
  );
}

/**
 * The corner of a graph canvas: the minimap over the zoom group, on a stand-in drawing with
 * one node in each tone. The zoom here steps through the real stops so the readout and the
 * disabled ends show; the canvases themselves drive both from `useCanvasView`, which needs a
 * keyboard map the gallery does not have.
 */
function CanvasCornerDemo(): JSX.Element {
  const [view, setView] = useState<CanvasView>(REST);
  const [direction, setDirection] = useState<LayoutDirection>("horizontal");
  const [minimap, setMinimap] = useState(true);
  const step = (way: 1 | -1) => {
    const index = ZOOM_STOPS.indexOf(view.scale);
    const next = ZOOM_STOPS[Math.min(ZOOM_STOPS.length - 1, Math.max(0, index + way))] ?? view.scale;
    setView({ ...view, scale: Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, next)) });
  };
  const turned = direction === "vertical";
  // Five boxes in a row (or a column, turned), one per tone, the third selected.
  const nodes: MinimapNode[] = (["plain", "strong", "running", "waiting", "failed"] as const).map((tone, i) => ({
    id: tone,
    x: turned ? 32 : 32 + i * 256,
    y: turned ? 32 + i * 176 : 32,
    width: 192,
    height: 112,
    tone,
    selected: i === 2,
  }));
  const content = turned ? { width: 256, height: 944 } : { width: 1344, height: 176 };
  return (
    <div className="preview__corner">
      {minimap && (
        <GraphMinimap
          content={content}
          nodes={nodes}
          view={view}
          viewport={{ width: 640, height: 400 }}
          onPan={(pan) => setView({ ...view, pan })}
        />
      )}
      <CanvasControls
        label="Preview graph view"
        scale={view.scale}
        onZoomIn={() => step(1)}
        onZoomOut={() => step(-1)}
        onRest={() => setView(REST)}
        onFit={() => setView({ scale: 0.5, pan: { x: 0, y: 0 } })}
        direction={direction}
        onToggleDirection={() => setDirection(turned ? "horizontal" : "vertical")}
        minimap={minimap}
        onToggleMinimap={() => setMinimap(!minimap)}
      />
    </div>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }): JSX.Element {
  return (
    <section className="preview__section">
      <Text style="heading" as="h2">
        {title}
      </Text>
      {children}
    </section>
  );
}

const noop = (): void => {};
