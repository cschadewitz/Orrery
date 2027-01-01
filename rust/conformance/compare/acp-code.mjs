/**
 * What the scenarios `opencode`, `copilot-cli`, `cline`, `gemini-cli` and `pi` have in common: the real agent in whole
 * programs, over ACP and behind its guard if it has one. Turns, tools, permissions, helpers, sessions that steps share, a launch that is refused, a
 * model that fails, cancels, a kill and a restart.
 *
 * The program must be the version that Orrery has verified. The model is a stand-in, so no account is needed, and what
 * it is asked is compared: the prompts, the tools that the agent has and what each of its calls came back with.
 */
import { appendFileSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { configure, runs, step, wait, workflowOf } from "./agents.mjs";
import { LAX, NEEDS, TOOLS, agentsOf, letGo, script, secrets, startModel } from "./real-acp.mjs";
import { rest } from "./scenarios/runs-nodes.mjs";

/** The scenario with the agent `id`. */
export function scenarioOf(id) {
  const { run, read, write, edit, fetch, helper } = TOOLS[id];
  const [turn, all] = [`${id}-turn`, `${id}-all`];
  let model;

  // OpenCode writes a file by itself while it asks Orrery for the same. Orrery does not write to one that has come up
  // since it looked, so what it notes of a new file is up to OpenCode's speed. This one is there before, and OpenCode
  // writes over what it has read only.
  const file = (workspace) => join(workspace, `${id}.txt`);
  /** What one session does, one step after the other. */
  const turns = (workspace, home) => ({
    "an allowed command": [run("echo yes > yes.txt")],
    "a denied command": [run("echo no > no.txt")],
    "a command it asks for": [run("echo maybe > maybe.txt")],
    "a command that changes nothing": [run("echo no")],
    "a read": [read(join(workspace, "notes.txt"))],
    "a read outside": [read(join(home, "outside", "secret.txt"))],
    "a write": [...(id === "opencode" ? [read(file(workspace))] : []), write(file(workspace), "written")],
    "an edit": [edit(join(workspace, "notes.txt"), "a line of notes", "a line that was edited")],
    "a write to what is protected": [write(join(workspace, ".orrery", "runs", "x.jsonl"), "{}")],
    "a page": [fetch("http://127.0.0.1:9/")],
    "a helper": [helper(script(run("touch helped.txt")))],
    "three calls": [run("echo yes > 1.txt"), run("echo no > 2.txt"), run("echo maybe > 3.txt")],
  });

  return {
    needs: NEEDS[id],
    asides: true,
    async prepare(workspace, home) {
      model = await startModel();
      mkdirSync(join(home, "outside"));
      writeFileSync(join(home, "outside", "secret.txt"), "not for an agent\n");
      writeFileSync(join(workspace, "notes.txt"), "a line of notes\n");
      if (id === "opencode") writeFileSync(file(workspace), "from before\n");
      const pooled = (steps) => step(`${id}-pooled`, { prompt: script(...steps) });
      const cases = Object.entries(turns(workspace, home));
      const path = `.orrery/${id}/{{ run.id }}.md`;
      const produces = [{ kind: "note", name: "note", path }];
      // The stand-in model does not read where it shall write, so its command finds the step's own directory.
      const command = [
        "run={{ run.id }}",
        "step=$(grep -oE 'step_[0-9A-Z]{26}' .orrery/runs/$run.jsonl | tail -1)",
        `dir=.orrery/${id}/.orrery-attempts/$run/$step`,
        "mkdir -p $dir && echo yes > $dir/$run.md",
      ].join("; ");
      configure(workspace, await agentsOf(id, model, home), [
        workflowOf(turn, { work: step(id, { prompt: "{{ vars.say }}" }) }),
        workflowOf(all, Object.fromEntries(cases.map(([what, steps]) => [what.replaceAll(" ", "-"), pooled(steps)]))),
        workflowOf(`${id}-deliver`, { work: step(id, { prompt: script(run(command)), produces }) }),
        ...(LAX[id] ? [workflowOf(`${id}-lax`, { work: step(`${id}-lax`) })] : []),
        workflowOf(`${id}-between`, {
          one: pooled([]),
          gate: { type: "decision", source: { kind: "human", question: "Go on?" }, options: ["on"] },
          two: pooled([run("echo yes > last.txt")]),
        }),
      ]);
      appendFileSync(join(workspace, "orrery.config.yaml"), `\nsecrets: ${JSON.stringify(secrets(home))}\n`);
    },

    async session({ start: serve, home, record }) {
      let daemon = await serve();
      const { begin, story, asked, answer, play } = runs({
        daemon: () => daemon,
        record,
        admission: (workflowId, text) => ({ workflowId, ...(text !== undefined && { vars: { say: text } }) }),
      });
      /** What the model was asked since the last time. */
      const told = (what) => record(`the model at ${what}`, model.sent());

      await daemon.call("agents.ping", { agentId: id });
      await play(turn, "Say hello.");
      told("a turn");
      await play(all);
      told("many turns");
      await play(`${id}-deliver`);
      told("a deliverable");
      if (LAX[id]) await play(`${id}-lax`);
      told("a launch that is refused");
      // The others say this on their standard error as well as in their answer. Which of the two a daemon has first,
      // and so whether those words are in the run's error, is a matter of speed.
      if (id === "copilot") {
        await play(turn, script({ status: 400 }));
        told("a model that fails");
      }

      // Asked twice for the same, with the widest answer to the first and a no to the second. Pi asks nobody.
      if (id !== "pi") {
        const same = run("echo maybe >> again.txt");
        const twice = await begin(turn, script(same, same));
        const first = await asked(twice);
        const always = first.options.find((option) => /always/.test(option.id));
        await answer(first, { optionId: (always ?? first.options[0]).id });
        const second = await asked(twice, first);
        const no = second.options.find(({ destructive }) => destructive) ?? second.options.at(-1);
        await answer(second, { optionId: no.id, note: "Not in this checkout." });
        await story(twice);
        told("a refused command");
      }

      // A model that never answers, in a turn that is then cancelled.
      const slow = async () => {
        const hangs = model.hangs();
        const runId = await begin(turn, script({ hang: true }));
        await hangs;
        // What the agent said before it asked the model is in the log by then.
        await wait(1_000);
        return runId;
      };
      const cancelled = await slow();
      await daemon.call("runs.cancel", { runId: cancelled, reason: "Enough." });
      await story(cancelled);
      told("a cancelled turn");

      // Killed in a turn, and stopped while a person has the run.
      const killed = await slow();
      await daemon.stop("SIGKILL");
      daemon = await serve();
      await daemon.call("runs.recovery", { runId: killed });
      await daemon.call("runs.cancel", { runId: killed, reason: "Enough." });
      const between = await begin(`${id}-between`);
      const gate = await asked(between);
      await rest(daemon, between);
      await daemon.stop();
      daemon = await serve();
      await daemon.until("inputs.list", { runId: between }, ({ inputs }) => inputs.length > 0);
      await answer(gate, { optionId: "on" });
      await daemon.call("runs.resume", { runId: between });
      await story(between);
      told("a session after a restart");
      await daemon.call("agents.list", {});
      await daemon.call("runs.list", { limit: 100 });
      await daemon.stop();
      letGo(id, { home, record });
    },
  };
}
