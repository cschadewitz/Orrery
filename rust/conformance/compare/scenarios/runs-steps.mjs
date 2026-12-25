/** Agent steps: what they are given, what they must write, and what a decision makes of it. */
import { begin, hello, line, stage, story } from "./runs-nodes.mjs";

export const about = "agent steps, their artifacts, and decisions by an artifact, an agent and a matrix";

const builder = { role: "builder" };
const at = (name) => `.orrery/steps/{{ vars.slug }}/${name}.md`;

const HANDS = line(
  "hands",
  {
    // Nothing first, then a note without its title, then one too short, then the one that counts.
    note: {
      type: "agent",
      agent: builder,
      prompt: "Write a note about {{ vars.topic }}, {{ vars.twice }} times.",
      vars: { twice: "=vars.n * 2" },
      produces: [
        {
          kind: "note",
          name: "first-note",
          path: at("note"),
          validate: { requiredFields: ["title", "by.name"], fieldValues: { mood: ["calm", "2"] }, minBodyLength: 12 },
        },
      ],
      completion: { maxFollowUps: 4 },
    },
    // By kind, by name under another name, by the step that made it, and one that is not there.
    report: {
      type: "agent",
      agent: { id: "scripted" },
      prompt: "Report on {{ inputs.source.data.title }} ({{ inputs.mine.version }}).",
      inputs: [
        { kind: "note", as: "source" },
        { name: "first-note", as: "mine" },
        { fromNode: "note", as: "theirs" },
        { name: "nobody-wrote-it", required: false },
      ],
      produces: [
        { kind: "report", path: at("report") },
        { kind: "extra", path: at("extra"), required: false },
        {
          kind: "listing",
          name: "files",
          path: ".orrery/steps/{{ vars.slug }}/files.json",
          mediaType: "application/json",
        },
      ],
    },
    // The same name again is its next version.
    again: {
      type: "agent",
      agent: "scripted",
      prompt: "Write the note again.",
      inputs: [{ name: "first-note" }],
      produces: [{ kind: "note", name: "first-note", path: at("again") }],
    },
    // An agent asked for no artifact only takes its turn.
    talk: { type: "agent", agent: builder, prompt: "Say something about {{ artifacts.report.data.verdict.word }}." },
    kept: {
      type: "set",
      vars: {
        version: "=artifacts['first-note'].version",
        words: "=artifactsByKind.note.data.title",
        verdict: "=artifacts.report.data.verdict.word",
        files: "=len(artifacts.files.data.files)",
        did: "=steps.report.status",
      },
    },
    byArtifact: {
      type: "decision",
      source: { kind: "artifact", artifact: "report", field: "verdict.word" },
      options: ["fine", { id: "poor", label: "Poor", consequence: "It is done again.", destructive: true }],
    },
    byAgent: {
      type: "decision",
      source: {
        kind: "agent",
        agent: { role: "reviewer" },
        prompt: "Choose for {{ vars.topic }}.",
        inputs: [{ kind: "report" }],
      },
      options: ["left", "right"],
    },
    matrix: {
      type: "agent",
      agent: { role: "planner" },
      prompt: "Weigh the options.",
      produces: [{ kind: "decision-matrix", name: "report-matrix", path: at("matrix") }],
    },
    byMatrix: {
      type: "decision",
      source: { kind: "matrix", artifact: "report-matrix" },
      options: ["cheap", "quick"],
    },
    done: { type: "end", outcome: "success" },
  },
  { vars: { slug: "one", topic: "ships", n: 3 }, edges: [{ from: "byAgent", to: "done", when: "choice != 'left'" }] },
);

const PLAYBOOK = {
  greeting: "Reading.",
  kinds: {
    note: [
      { skip: true },
      { data: { by: { name: "A" } }, body: "Long enough, but it has no title." },
      { data: { title: "Short", by: { name: "A" } }, body: "Too short." },
      { data: { title: "Mood", by: { name: "A" }, mood: "wild" }, body: "Long enough, and in the wrong mood." },
      {
        data: { title: "Ships", by: { name: "A" }, mood: 2 },
        body: "Occurrence {n} of {kind}, long enough.",
        say: "At last.",
      },
      { data: { title: "Ships again", tags: ["a", "b"] }, body: "Written again." },
    ],
    report: [{ data: { verdict: { word: "fine" }, "verdict.word": "poor" }, body: "# Report\n\nAll of it.\n" }],
    extra: [{ skip: true }],
    listing: [{ content: '{ "files": ["a", "b"] }\n' }],
    decision: [{ data: { choice: "left", rationale: "It is nearer." }, body: "Left." }],
    "decision-matrix": [
      {
        data: {
          key: "which-one",
          title: "Which one",
          criteria: [
            { key: "cost", name: "Cost", weight: 2 },
            { key: "speed", name: "Speed", weight: 1 },
          ],
          options: [
            { key: "cheap", name: "Cheap", scores: { cost: 5, speed: 1 } },
            { key: "quick", name: "Quick", scores: { cost: 1, speed: 5 } },
          ],
        },
        body: "Weighed.",
      },
    ],
  },
};

export function prepare(workspace) {
  stage(workspace, { workflows: [HANDS], playbook: PLAYBOOK });
}

export async function run(daemon) {
  await hello(daemon);
  await story(daemon, await begin(daemon, "hands"), { artifacts: true });
}
