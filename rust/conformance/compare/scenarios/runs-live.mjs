/** An agent that asks while it works: its turn waits for the answer, which goes to this daemon or nowhere. */
import { hello, launch, line, rest, stage, story } from "./runs-nodes.mjs";

export const about =
  "permission asks and questions of a working agent, answered, refused, kept for later and cancelled";

const step = (kind, more) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/live/${kind}.md` }],
  completion: { maxFollowUps: 1 },
  ...more,
});

const ASKING = line("asking", {
  once: step("once"),
  denied: step("denied"),
  always: step("always"),
  form: step("form"),
  declined: step("declined"),
  refused: step("refused"),
  done: { type: "end" },
});
const WAITING = line("waiting", { once: step("cancelled"), done: { type: "end" } });

const outside = (name) => ({ askPermission: true, permissionPath: `/elsewhere/${name}` });

const playbook = (workspace) => ({
  kinds: {
    once: [{ ...outside("once.md"), body: "Allowed once." }],
    denied: [{ ...outside("denied.md"), body: "Not this." }, { body: "Without asking." }],
    always: [{ askPermission: true, permissionPath: `${workspace}/deep/always.md`, body: "Allowed for good." }],
    form: [
      {
        elicit: {
          message: "How shall it be done?",
          requestedSchema: {
            type: "object",
            properties: {
              way: { type: "string", title: "Way", enum: ["left", "right"] },
              parts: { type: "array", items: { type: "string", enum: ["a", "b", "c"] }, minItems: 1, maxItems: 2 },
              name: { type: "string", description: "Any name.", minLength: 2, maxLength: 5 },
              count: { type: "integer", minimum: 1, maximum: 3, default: 2 },
              sure: { type: "boolean", default: false },
            },
            required: ["way", "name"],
          },
        },
        // Then the same place again, which a rule now covers.
        askPermission: true,
        permissionPath: `${workspace}/deep/always.md`,
        body: "Answered: {answer}",
      },
    ],
    declined: [
      {
        elicit: {
          message: "Will you say?",
          requestedSchema: { type: "object", properties: { it: { type: "string" } } },
        },
        body: "Answered: {answer}",
      },
    ],
    // Forms Orrery does not show to anybody.
    refused: [
      {
        elicit: {
          message: "What is the password?",
          requestedSchema: { type: "object", properties: { secret: { type: "string", format: "password" } } },
        },
        body: "Answered: {answer}",
      },
    ],
    cancelled: [{ ...outside("cancelled.md"), body: "Never." }],
  },
});

export function prepare(workspace) {
  stage(workspace, {
    workflows: [ASKING, WAITING],
    playbook: playbook(workspace),
    // Whatever no rule names is asked, so that a rule can be made of an answer.
    edit(config) {
      config.agents[0].permissions = { default: "ask", rules: [{ match: { kind: "read" }, decision: "allow" }] };
    },
  });
}

export async function run(daemon) {
  const { call, until } = daemon;
  await hello(daemon);
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["input.opened", "input.answered", "input.invalidated"] });
  socket.drain("subscribed");
  /** Wait for the next question of a run: the one after `last`. */
  const asked = async (runId, last) => {
    const { result } = await until("inputs.list", { runId }, ({ inputs: [first] }) => first && first.id !== last?.id);
    return result.inputs[0];
  };
  const answer = (input, optionId, more) =>
    call("inputs.answer", { requestId: input.id, optionId, live: input.live?.target, ...more });

  const { result } = await launch(daemon, "runs.admit", { workflowId: "asking", vars: {} });
  if (!result?.runId) return;
  const { runId } = result;

  // Allowed once, after everything that is no answer to it.
  const once = await asked(runId);
  await call("runs.get", { runId });
  await call("runs.liveSession", { runId, stepRunId: once.stepRunId });
  await answer(once, "perhaps");
  await answer(once, "allow", { live: undefined });
  await answer(once, "allow", { live: { ...once.live?.target, invocationId: "another" } });
  await answer(once, "allow", { live: { ...once.live?.target, stepRunId: "another" } });
  await answer(once, "allow", { resume: false });
  await answer(once, "allow", { always: { decision: "allow" } });
  await answer(once, "allow", { always: { decision: "allow", previewRef: "another" } });
  await answer(once, "allow", { note: "Only this one." });

  const denied = await asked(runId, once);
  await answer(once, "allow");
  await answer(denied, "deny", { note: "Not there." });

  // A rule is kept that was shown, for as long as was said.
  const always = await asked(runId, denied);
  const shown = always.standing?.allow?.ref;
  await answer(always, "allow", { always: { decision: "allow", previewRef: "another" } });
  await answer(always, "deny", { always: { decision: "allow", previewRef: shown } });
  await answer(always, "allow", { always: { decision: "allow", previewRef: shown, durationMs: 0 } });
  await answer(always, "allow", { always: { decision: "allow", previewRef: shown, durationMs: 86_400_000 } });

  // The next step fills in a form, then asks for the same, which nobody hears of.
  const form = await asked(runId, always);
  const accept = (content) => JSON.stringify({ action: "accept", content });
  await answer(form, "left");
  await answer(form, accept({ way: "left" }));
  await answer(form, accept({ way: "back", name: "Name" }));
  await answer(form, accept({ way: "left", name: "Too long a name", count: 9, parts: ["a", "b", "c"], more: 1 }));
  await answer(form, accept({ way: "left", name: "Name" }), { always: { decision: "allow", previewRef: "none" } });
  await answer(form, accept({ way: "left", name: "Name", parts: ["b", "a"], count: 3, sure: true }));
  const declined = await asked(runId, form);
  await answer(declined, JSON.stringify({ action: "decline" }));
  await rest(daemon, runId);
  await story(daemon, runId, { artifacts: true });

  // Cancelled while its agent waits for an answer.
  const { result: second } = await launch(daemon, "runs.admit", { workflowId: "waiting", vars: {} });
  const never = await asked(second.runId);
  await call("runs.cancel", { runId: second.runId, reason: "Never mind." });
  await rest(daemon, second.runId);
  await call("inputs.list", { runId: second.runId });
  await answer(never, "allow");
  await story(daemon, second.runId);
  // Whether a question or the last that the agent said before it is written first is a matter of speed.
  const heard = socket.messages.splice(0);
  for (const { params } of heard) if (params?.seq !== undefined) params.seq = "its place in the run";
  daemon.record("what the socket heard of the questions", heard);
  socket.close();
}
