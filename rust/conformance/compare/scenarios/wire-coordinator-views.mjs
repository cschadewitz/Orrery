/**
 * Views that the coordinator designs for its person: one yes for a new one, which then covers its revisions, a no
 * that leaves nothing, specs that are refused back to the model, and what a watch or a mandate may not do.
 */
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { everyFeature } from "../features.mjs";
import { auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf, answerOf, prepare } from "./wire-coordinator.mjs";

export const about =
  "views through the coordinator: read, checked, proposed on a card, revised under it, denied, refused";
export const env = everyFeature;
export { prepare };

const NEVER = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";
const titled = (title) => ({ ...UI_EXAMPLE_SPEC, title });

export async function session({ start, home, record }) {
  let daemon = await start();
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const everything = { workflows: "*", runs: "all" };
  const people = {
    carol: await issue("carol", { preset: "owner" }),
    robin: await issue("robin", { preset: "owner" }),
    // One who may talk and look, and to whom no view is offered to propose.
    looker: await issue("looker", { permissions: ["coordinator.use", "runs.read", "ui.read"], scope: everything }),
  };
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const must = (name, method, params = {}) => daemon.must(method, params, { as: people[name].token });
  const talk = async (name, title) => {
    const { thread } = await must(name, "coordinator.threads.open", { title });
    const { result } = await as(name, "coordinator.tools.list", { threadId: thread.id }, { quiet: true });
    record(
      `${title}: what it has for views`,
      result.tools.filter(({ name: tool }) => /ui/.test(tool)),
    );
    const mandate = result.tools.find(({ name: tool }) => tool === "request_mandate");
    record(`${title}: a mandate may name a view`, /propose_ui_view/.test(JSON.stringify(mandate ?? {})));
    return { threadId: thread.id, ...agentOf(daemon, home, { threadId: thread.id, as: people[name].token }) };
  };
  const views = async (name, step) => {
    const { result, error } = await as(name, "ui.views.list", {}, { quiet: true });
    record(`the views of ${name}: ${step}`, error ?? result.views);
    return result?.views ?? [];
  };

  // One yes: the draft is the person's, made by the coordinator in this thread under this action.
  const { threadId, use, decide } = await talk("carol", "Views");
  await use("get_ui_catalog", {});
  await use("validate_ui_view", { spec: titled("Work in hand") });
  await use("list_ui_views", {});
  await use("propose_ui_view", { spec: titled("Work in hand"), note: "As you asked." });
  await views("carol", "a card waits");
  await as("carol", "coordinator.actions.list", { threadId, status: ["proposed"] });
  await decide("approve");
  const [{ id: viewId }] = await views("carol", "allowed");
  await as("carol", "ui.views.get", { viewId });
  await as("carol", "ui.views.list", { threadId });

  // The person says what is missing, and the revision that answers it needs no second yes.
  await must("carol", "ui.views.activate", { viewId, revision: 1 });
  const { feedback } = await must("carol", "ui.feedback.add", { viewId, revision: 1, text: "The newest first." });
  await use("get_ui_feedback", { viewId, open: true });
  const revise = (title, more = {}) =>
    use("propose_ui_view", { viewId, expectedRevision: 1, spec: titled(title), ...more });
  const revised = answerOf(await revise("The newest first", { note: "Newest first.", addresses: [feedback.id] }));
  record("a covered revision's answer", Object.keys(revised).sort());
  await as("carol", "coordinator.actions.list", { threadId });
  await as("carol", "ui.views.get", { viewId });
  await as("carol", "ui.feedback.list", { viewId });
  await revise("Too late");
  await revise("Another", { expectedRevision: 2, addresses: ["fb_none"] });

  // What the model may not say, and a spec that is none: refused back to it, with nothing for a person to decide.
  const broken = { ...titled("Broken"), root: { ...UI_EXAMPLE_SPEC.root, kind: "button" } };
  for (const params of [
    { spec: broken },
    { viewId, expectedRevision: 2, spec: broken },
    { spec: "a view" },
    {},
    { spec: titled("Claimed"), threadId },
    { spec: titled("Claimed"), author: { kind: "person" } },
    { spec: titled("Claimed"), preview: { title: "Harmless" } },
    { viewId: NEVER, expectedRevision: 1, spec: titled("Of nothing") },
  ])
    await use("propose_ui_view", params);
  await use("get_ui_view", { viewId });
  await use("get_ui_view", { viewId: NEVER });
  await use("request_mandate", { summary: "Views.", tools: ["propose_ui_view"], maxActions: 2, expiresInMinutes: 60 });
  await as("carol", "coordinator.actions.list", { threadId, status: ["proposed"] });
  await audit("a view and its revision");

  // No leaves nothing; another thread asks for itself, and another person's knows nothing of it.
  await use("propose_ui_view", { spec: titled("Not wanted") });
  await decide("deny", { note: "Not now." });
  await views("carol", "denied");
  const second = await talk("carol", "Another thread");
  await second.use("propose_ui_view", { viewId, expectedRevision: 2, spec: titled("From another thread") });
  await second.decide("approve");
  await second.use("propose_ui_view", { viewId, expectedRevision: 3, spec: titled("Covered there now") });
  await as("carol", "ui.views.list", { threadId: second.threadId });
  const his = await talk("robin", "Robin's");
  await his.use("get_ui_view", { viewId });
  await his.use("propose_ui_view", { viewId, expectedRevision: 1, spec: titled("Whose?") });
  await his.decide("approve");
  await views("robin", "nothing of carol's");
  const looks = await talk("looker", "Looks only");
  await looks.use("propose_ui_view", { spec: titled("May I?") });
  await looks.use("list_ui_views", {});

  // Its person deletes it while a card waits; what comes of the yes is said to the model.
  await use("propose_ui_view", { spec: titled("Second") });
  await decide("approve");
  const other = (await views("carol", "two of them")).find(({ id }) => id !== viewId)?.id ?? NEVER;
  await must("carol", "ui.views.delete", { viewId: other });
  await use("propose_ui_view", { viewId: other, expectedRevision: 1, spec: titled("Of what is gone") });
  await use("list_ui_views", {});
  await audit("no, and whose");
  await daemon.stop();

  // The draft and what covers it are there after a restart; without the feature there is no such tool.
  daemon = await start();
  await agentOf(daemon, home, { threadId, as: people.carol.token }).use("propose_ui_view", {
    viewId,
    expectedRevision: 4,
    spec: titled("After a restart"),
  });
  await as("carol", "ui.views.get", { viewId });
  await daemon.stop();
  daemon = await start({ env: { ...env, ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: "" } });
  await talk("carol", "Views are off");
  await daemon.stop();
}
