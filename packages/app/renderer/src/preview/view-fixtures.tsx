/**
 * The spec renderer at `#preview`: the protocol's own fixtures, drawn (#1970).
 *
 * `packages/protocol/fixtures/agent-ui-v1/` is the contract every renderer of a view spec is
 * held to, so it is also this gallery: each valid spec as the renderer draws it, and then the
 * cases a person should never be surprised by, each from a fixture too. A binding in each of
 * its states, the last known rows of a daemon that stopped answering, a block of a kind from
 * a newer Orrery, and three specs that are refused and draw nothing of their own. The 1.1
 * kinds (#1976: a timeline and the two embedded graphs) are the `trends-and-graphs` fixture,
 * drawn from its own canned answer.
 *
 * `preview.tsx` mounts this once per theme. The data is the fixtures' canned answer where
 * one exists and `view-sample-data.ts`'s otherwise; no daemon is asked, nothing opens, and
 * times are absolute so two renders are the same picture.
 */
import type { JSX } from "react";
import { readAnswer, type BindingState, type ViewData } from "../agent-ui/view-data.js";
import { RenderView } from "../agent-ui/render-view.js";
import { readSpec } from "../agent-ui/spec.js";
import { Text, ViewFrame } from "../ui/index.js";
import { SAMPLE_AS_OF, sampleAnswers } from "./view-sample-data.js";

const FIXTURES = "../../../../protocol/fixtures/agent-ui-v1/";

/* Eager and by name: the gallery is a dev-only page, and a fixture added to `valid/` joins it. */
const files = import.meta.glob<unknown>(
  [
    "../../../../protocol/fixtures/agent-ui-v1/valid/*.json",
    "../../../../protocol/fixtures/agent-ui-v1/data/*.json",
    "../../../../protocol/fixtures/agent-ui-v1/newer/next-minor-unknown-kind-and-source.json",
    "../../../../protocol/fixtures/agent-ui-v1/invalid/unknown-kind-button.json",
    "../../../../protocol/fixtures/agent-ui-v1/invalid/spec-major-2.json",
    "../../../../protocol/fixtures/agent-ui-v1/limits/nodes-over.json",
  ],
  { eager: true, import: "default" },
);

const fixture = (name: string): unknown => files[`${FIXTURES}${name}`];

/** The names of the valid specs, as the gallery lists them. */
export const VALID_FIXTURES: readonly string[] = Object.keys(files)
  .filter((path) => path.startsWith(`${FIXTURES}valid/`))
  .map((path) => path.slice(FIXTURES.length))
  .sort();

/** A canned `ui.data.query` result's bindings, read as the app reads the bridge's. */
function answered(bindings: Readonly<Record<string, unknown>>): Record<string, BindingState> {
  return Object.fromEntries(Object.entries(bindings).map(([id, wire]) => [id, readAnswer(wire).state]));
}

const bindingsOf = (name: string): Readonly<Record<string, unknown>> =>
  (fixture(name) as { bindings: Record<string, unknown> }).bindings;

/** Data for a spec with no canned answer of its own: its sources' fields, with fixed values. */
function sampled(spec: unknown, count?: number): ViewData {
  const reading = readSpec(spec);
  return reading.ok ? answered(sampleAnswers(reading.spec.data, count)) : {};
}

/** The same answers, held as the last known: what is on screen when the daemon stops answering. */
function lastKnown(data: ViewData): ViewData {
  return Object.fromEntries(
    Object.entries(data).map(([id, binding]) => [id, binding.state === "ok" ? { ...binding, stale: true } : binding]),
  );
}

const ACTIVE_WORK = "valid/active-work.json";

/** A valid spec's own canned answer, when the fixtures hold one: `data/` under the same name. */
function canned(name: string): ViewData | undefined {
  const file = name.replace(/^valid\//, "data/");
  return fixture(file) === undefined ? undefined : answered(bindingsOf(file));
}

interface Case {
  /** What the case shows, as the gallery labels it. */
  label: string;
  spec: unknown;
  data: ViewData;
}

function cases(): Case[] {
  const active = fixture(ACTIVE_WORK);
  const live = answered(bindingsOf("data/active-work.json"));
  const states = answered(bindingsOf("data/active-work-states.json"));
  const newer = fixture("newer/next-minor-unknown-kind-and-source.json");
  return [
    ...VALID_FIXTURES.map((name) => ({
      label: name,
      spec: fixture(name),
      data: canned(name) ?? sampled(fixture(name)),
    })),
    { label: "Every binding answered with nothing", spec: active, data: sampled(active, 0) },
    { label: "A binding with no rows, one with no access", spec: active, data: states },
    {
      label: "Every state a binding can be in",
      spec: active,
      data: {
        ...live,
        waiting: { state: "loading" },
        slots: { state: "failed" },
        week: { state: "not-found" },
        byWorkflow: { state: "unavailable" },
        agents: { state: "forbidden" },
      },
    },
    { label: "The last known rows, while the daemon cannot be asked", spec: active, data: lastKnown(live) },
    { label: "A block of a kind from a newer Orrery", spec: newer, data: sampled(newer) },
    { label: "Refused: a kind the catalog does not hold", spec: fixture("invalid/unknown-kind-button.json"), data: {} },
    { label: "Refused: more than one view may hold", spec: fixture("limits/nodes-over.json"), data: {} },
    { label: "Refused: a format this app does not read", spec: fixture("invalid/spec-major-2.json"), data: {} },
  ];
}

function FixtureView({ label, spec, data }: Case): JSX.Element {
  const reading = readSpec(spec);
  return (
    <div className="preview__density">
      <Text style="eyebrow">{label}</Text>
      <div className="preview__pane preview__view">
        <ViewFrame
          title={reading.ok ? reading.spec.title : "View"}
          author="the coordinator"
          revision={1}
          dataAsOf={new Date(SAMPLE_AS_OF)}
        >
          <RenderView spec={spec} data={data} author="the coordinator" timeShow="absolute" />
        </ViewFrame>
      </div>
    </div>
  );
}

export function ViewFixtures(): JSX.Element {
  return (
    <div className="preview__stack preview__stack--fill">
      {cases().map((one) => (
        <FixtureView key={one.label} {...one} />
      ))}
    </div>
  );
}
