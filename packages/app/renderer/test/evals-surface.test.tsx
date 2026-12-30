// @vitest-environment happy-dom
/**
 * The Evals surface (#2475), through the chrome that mounts it and against suites and experiments
 * scripted over the fake bridge (`fixtures-evals.ts`).
 *
 * What is held here is the issue's list: the surface exists only for a daemon that lists the
 * methods; an experiment leads with its answer in words; the grid says every count in words, is one
 * tab stop and is walked by the arrows; a cell leads to its trials, a trial to its run and to
 * another trial beside it; nothing starts before its trials, limits and judges are on screen; and
 * a start or a cancel is the person's, under the connection it was shown on.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { EVALS_READ_METHODS } from "@orrery/protocol";
import { ANNOUNCER_ATTRIBUTE } from "../src/a11y/announcer.js";
import { forgetSentStarts } from "../src/evals/sent-starts.js";
import { evalUrl, evalsUrl } from "../src/route-table.js";
import type { FakeBridge } from "./fake-bridge.js";
import {
  DONE_ID,
  RUNNING_ID,
  SUITE_ID,
  WORSE_TEXT,
  digest,
  experimentId,
  installEvals,
  planView,
  stored,
  suiteView,
  trial,
  type EvalStore,
} from "./fixtures-evals.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let store: EvalStore;
let h: Harness;

function mount(
  options: { deepLink?: string; methods?: readonly string[]; before?: () => void; off?: boolean } = {},
): void {
  fake = installBridge(options.deepLink === undefined ? {} : { deepLink: options.deepLink });
  teardown.push(fake.install());
  if (options.off !== true) store = installEvals(fake, options.methods);
  options.before?.();
  h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  forgetSentStarts();
  while (teardown.length) teardown.pop()?.();
});

const calls = (method: string): unknown[] => fake.calls.filter((call) => call.method === method).map((c) => c.params);
const pane = (): HTMLElement => document.querySelector<HTMLElement>(".orrery-main")!;
const dock = (): HTMLElement => document.querySelector<HTMLElement>(".orrery-panel")!;
const text = (element: Element | null): string => (element?.textContent ?? "").replaceAll("\u00a0", " ");
const button = (name: string | RegExp): Promise<HTMLElement> => screen.findByRole("button", { name });
const cells = (): string[] =>
  screen.getAllByRole("gridcell").map((cell) => (cell.getAttribute("aria-label") ?? "").replaceAll("\u00a0", " "));
const grid = (): Promise<HTMLElement> => screen.findByRole("grid", { name: "Cases by version" });
const activeCell = (element: HTMLElement): string | null | undefined =>
  document.getElementById(element.getAttribute("aria-activedescendant") ?? "")?.getAttribute("aria-label");
const announced = (): string => text(document.querySelector(`[${ANNOUNCER_ATTRIBUTE}]`));

describe("a daemon without evals", () => {
  it("has no Evals in the rail, and a link to an experiment says why it cannot open", async () => {
    mount({ off: true, deepLink: evalUrl(DONE_ID) });
    await waitFor(() => expect(text(document.body)).toContain("This daemon does not offer experiments"));
    expect(screen.queryByRole("button", { name: "Evals" })).toBeNull();
    expect(fake.calls.some((call) => call.method.startsWith("evals."))).toBe(false);
  });
});

describe("the suites", () => {
  it("lists every experiment newest first, with its state and counts in words", async () => {
    mount();
    fireEvent.click(await button("Evals"));
    const rows = await screen.findAllByRole("option");
    expect(rows.map(text)).toEqual([
      expect.stringMatching(/^Refund answers.*running1 of 2 trials finished · 1 of 2 passed$/),
      expect.stringMatching(/completed6 of 12 passed · 3 failed · 1 ungraded · 1 needed a person · 1 did not run$/),
    ]);
  });

  it("opens the selected experiment with Enter, and one that is clicked", async () => {
    mount({ deepLink: evalsUrl() });
    const list = await screen.findByRole("listbox", { name: "Experiments, newest first" });
    list.focus();
    fireEvent.keyDown(list, { key: "ArrowDown" });
    fireEvent.keyDown(list, { key: "ArrowDown" });
    expect(calls("evals.experiments.get")).toEqual([]);
    fireEvent.keyDown(list, { key: "Enter" });
    await screen.findByText(WORSE_TEXT);

    /* The suite's crumb is the way back, to that suite's experiments. */
    fireEvent.click(await button(/^Refund answers\s*suite$/));
    fireEvent.click((await screen.findAllByRole("option"))[0]!.firstElementChild!);
    await screen.findByText(/still running/);
  });

  it("shows what is wrong with a file that cannot run, and offers no start for it", async () => {
    mount({ deepLink: evalsUrl() });
    fireEvent.click(await button(/broken\.yaml/));
    expect(text(await screen.findByRole("list", { name: "Problems" }))).toBe("cases[0].ida case needs an id");
    expect(text(pane())).toContain("2 more not listed here");
    expect(screen.queryByRole("button", { name: /Start/ })).toBeNull();
  });

  it("reads the files again when asked, because nothing says one changed", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    await button("Refund answers");
    store.suites = [suiteView({ name: "Refunds" })];
    fireEvent.click(await button("Read again"));
    await button("Refunds");
    expect(screen.queryByRole("button", { name: /broken/ })).toBeNull();
  });

  it("says there are none yet, and where one goes", async () => {
    mount({
      deepLink: evalsUrl(),
      before: () => {
        store.suites = [];
        store.experiments = [];
      },
    });
    await screen.findByText("No experiments yet");
    expect(text(screen.getByRole("navigation", { name: "Eval suites" }))).toContain("No suites here");
  });

  it("reads older experiments when asked, and moves one that changes without reading the pages again", async () => {
    mount({ deepLink: evalsUrl(), before: () => (store.pageSize = 1) });
    expect(await screen.findAllByRole("option")).toHaveLength(1);
    fireEvent.click(await button("Show older"));
    await waitFor(() => expect(screen.getAllByRole("option")).toHaveLength(2));
    expect(screen.queryByRole("button", { name: "Show older" })).toBeNull();

    const lists = calls("evals.experiments.list").length;
    act(() => store.change(RUNNING_ID, (one) => (one.experiment = { ...one.experiment, state: "failed" })));
    await waitFor(() => expect(text(screen.getAllByRole("option")[0]!)).toContain("failed"));
    /* One somebody else started joins the top. */
    act(() => {
      store.experiments.push(stored(experimentId(9), [trial("a", "current", 1, undefined)], { state: "running" }));
      store.change(experimentId(9), () => undefined);
    });
    await waitFor(() => expect(screen.getAllByRole("option")).toHaveLength(3));
    expect(calls("evals.experiments.list")).toHaveLength(lists);
  });
});

describe("one experiment", () => {
  it("leads with the report's own sentence, then the versions, then the cases", async () => {
    mount({ deepLink: evalUrl(DONE_ID) });
    const verdict = await screen.findByText(WORSE_TEXT);
    const versions = screen.getByRole("table", { name: "Versions side by side" });
    const after = (a: Element, b: Element): boolean =>
      (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    expect(after(verdict, versions)).toBe(true);
    expect(after(versions, await grid())).toBe(true);
    const rows = within(versions).getAllByRole("row").slice(1).map(text);
    expect(rows[0]).toContain("current (baseline)support-answer v3");
    expect(rows[1]).toContain("1 needed a person · 1 did not run");
    /* A cost not every trial reported is not shown as the whole of it. */
    expect(rows[1]).toContain("not known for 1 of 5 trials");
  });

  it("says every count of a cell in words, and is one tab stop walked both ways", async () => {
    mount({ deepLink: evalUrl(DONE_ID) });
    const list = await grid();
    expect(cells()).toEqual([
      "late-refund, current: 2 of 2 passed",
      "late-refund, shorter-prompt: 1 of 2 passed, 1 failed",
      "no-receipt, current: 1 of 2 passed, 1 ungraded",
      "no-receipt, shorter-prompt: 0 of 2 passed, 1 failed, 1 needed a person",
      "gift-card, current: 2 of 2 passed",
      "gift-card, shorter-prompt: 0 of 2 passed, 1 failed, 1 did not run",
    ]);
    expect(list.querySelectorAll('[tabindex="0"], button')).toHaveLength(0);
    list.focus();
    fireEvent.keyDown(list, { key: "ArrowDown" });
    fireEvent.keyDown(list, { key: "ArrowRight" });
    expect(activeCell(list)).toContain("late-refund, shorter-prompt");
    fireEvent.keyDown(list, { key: "ArrowRight" });
    fireEvent.keyDown(list, { key: "ArrowDown" });
    expect(activeCell(list)).toContain("no-receipt, shorter-prompt");
    fireEvent.keyDown(list, { key: "ArrowLeft" });
    expect(activeCell(list)).toContain("no-receipt, current");
    expect(calls("evals.trials.list")).toEqual([]);
    fireEvent.keyDown(list, { key: "Enter" });
    await waitFor(() => expect(text(dock())).toContain("The judge gave no answer."));
  });

  it("draws only the rows on screen, however many cases there are", async () => {
    const trials = Array.from({ length: 200 }, (_, index) => trial(`case-${index}`, "current", 1, "pass"));
    mount({ deepLink: evalUrl(DONE_ID), before: () => (store.experiments = [stored(DONE_ID, trials)]) });
    await grid();
    expect(text(pane())).toContain("200 cases");
    expect(screen.getAllByRole("gridcell").length).toBeLessThan(100);
    expect(text(pane())).toContain("There is one version, so there is nothing to compare it with.");
  });

  it("goes from a case the version did worse on to its trials, with why, and to a run", async () => {
    mount({ deepLink: evalUrl(DONE_ID) });
    fireEvent.click(await button("late-refund"));
    await waitFor(() => expect(text(dock())).toContain("It promises a refund after 60 days."));
    expect(activeCell(await grid())).toContain("late-refund, shorter-prompt");
    const panel = text(dock());
    expect(panel).toContain("Judged by claude with opus");
    expect(panel).toContain("does not decide");
    expect(panel).toContain("~$0.12 reported");
    fireEvent.click(within(dock()).getAllByRole("button", { name: "Open run" })[0]!);
    await waitFor(() => expect(screen.queryByRole("grid", { name: "Cases by version" })).toBeNull());
  });

  it("does not claim a reason the person may not read, or a run a trial never had", async () => {
    mount({
      deepLink: evalUrl(DONE_ID),
      before: () => {
        const { reason: _reason, ...grade } = trial("late-refund", "current", 1, "pass").grades[0]!;
        store.experiments[0]!.trials[0]!.grades = [grade];
      },
    });
    await grid();
    fireEvent.click(screen.getAllByRole("gridcell")[0]!);
    await waitFor(() => expect(text(dock())).toContain("your access does not include reading artifacts"));
    fireEvent.click(screen.getAllByRole("gridcell")[5]!);
    await waitFor(() => expect(text(dock())).toContain("Never ran properly"));
    expect(within(dock()).getAllByRole("button", { name: "Open run" })).toHaveLength(1);
  });

  it("puts two trials of a case side by side, and changes either side", async () => {
    mount({ deepLink: evalUrl(DONE_ID) });
    fireEvent.click(await button("late-refund"));
    fireEvent.click((await screen.findAllByRole("button", { name: "Compare…" }))[0]!);
    const compare = await screen.findByRole("region", { name: "Two trials of late-refund" });
    expect(document.activeElement).toBe(compare);
    const policy = await within(compare).findByRole("region", { name: "Grader follows-policy" });
    await waitFor(() => expect(text(policy)).toContain("They differ"));
    expect(text(policy)).toContain("It names the 30-day window.");
    fireEvent.click(within(compare).getByRole("button", { name: "First trial: repeat, Repeat 1" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Repeat 2" }));
    await waitFor(() => expect(text(policy)).toContain("The same answer"));
    fireEvent.click(within(compare).getByRole("button", { name: "Stop comparing" }));
    const list = await grid();
    await waitFor(() => expect(document.activeElement).toBe(list));
  });

  it("follows a running experiment to its end, and says so once", async () => {
    mount({ deepLink: evalUrl(RUNNING_ID) });
    await waitFor(() => expect(text(pane())).toContain("1 of 2 trials finished"));
    expect(text(pane())).not.toMatch(/remaining|left/);
    act(() =>
      store.change(RUNNING_ID, (one) => {
        one.trials[1] = trial("late-refund", "shorter-prompt", 1, "pass");
        one.experiment = { ...one.experiment, state: "completed" };
      }),
    );
    await waitFor(() => expect(text(pane())).toContain("2 of 2 trials finished"));
    await waitFor(() => expect(announced()).toContain("The experiment on Refund answers has completed."));
    expect(screen.queryByRole("button", { name: /Cancel experiment/ })).toBeNull();
  });

  it("keeps what it read when a later read fails, and lets it go when access ends", async () => {
    mount({ deepLink: evalUrl(DONE_ID) });
    await grid();
    store.refuse("evals.experiments.get", { code: "INTERNAL", message: "busy" });
    const reads = calls("evals.experiments.get").length;
    act(() => store.change(DONE_ID, () => undefined));
    await waitFor(() => expect(calls("evals.experiments.get").length).toBeGreaterThan(reads));
    expect(screen.getByText(WORSE_TEXT)).toBeTruthy();
    store.refuse("evals.experiments.get", { code: "AUTH_FORBIDDEN", message: "not allowed" });
    act(() => store.change(DONE_ID, () => undefined));
    await screen.findByText("Could not read this experiment");
    expect(screen.queryByText(WORSE_TEXT)).toBeNull();
  });

  it("says that an experiment is not here, with the id the link named", async () => {
    mount({ deepLink: evalUrl(experimentId(77)) });
    await screen.findByText("No experiment here matches");
    expect(text(pane())).toContain(experimentId(77));
  });
});

describe("starting one", () => {
  const review = async (): Promise<HTMLElement> => {
    fireEvent.click(await button("Start an experiment…"));
    return screen.findByRole("region", { name: "Start an experiment" });
  };

  it("shows the trials, the limits and the judges, and only then sends the plan it showed", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    const region = await review();
    const start = await within(region).findByRole("button", { name: /^Start 12\strials$/ });
    const shown = text(region);
    expect(shown).toContain("12 trials: 3 cases × 2 versions × 2 repeats");
    expect(shown).toContain("No limit. Nothing stops this experiment for what it spends.");
    expect(shown).toContain(
      "claude with opus grades follows-policy on every case. It is sent its rubric, the case's description, its inputs and its expected result, and from each trial answer.md.",
    );
    expect(calls("evals.start")).toEqual([]);
    fireEvent.click(start);
    await waitFor(() => expect(calls("evals.start")).toHaveLength(1));
    const { suiteId, suiteRevision, trials, planRevision } = planView();
    expect(calls("evals.start")[0]).toMatchObject({
      experimentId: experimentId(50),
      suiteId,
      suiteRevision,
      trials,
      planRevision,
      binding: expect.any(String) as string,
    });
    await screen.findByText("Running");
    expect(announced()).toContain("Started 12 trials of Refund answers.");
  });

  it("names a prompt and its agent, and no workflow Orrery made to run it", async () => {
    const target = { template: "support/answer", agent: { role: "writer" } };
    const made = { id: "orrery.prompt.0123456789abcdef", version: "1", revision: digest(9) };
    const plan = planView({ target });
    mount({ deepLink: evalsUrl(SUITE_ID) });
    store.plan = { ...plan, variants: plan.variants.map((variant) => ({ ...variant, workflow: made })) };
    const region = await review();
    await within(region).findByRole("button", { name: /^Start 12\strials$/ });
    expect(text(region)).toContain("Tests prompt support/answer, given to the writer role");
    expect(text(region)).not.toContain(made.id);
    expect(within(region).queryByRole("columnheader", { name: "Runs" })).toBeNull();
  });

  it("starts nothing when the suite changed, says so, and asks again with the new plan", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    const region = await review();
    const start = await within(region).findByRole("button", { name: /^Start 12\strials$/ });
    store.plan = planView({ experimentId: experimentId(51), planRevision: digest(41), trials: 18, repeats: 3 });
    fireEvent.click(start);
    await within(region).findByRole("button", { name: /^Start 18\strials$/ });
    expect(text(region)).toContain("so nothing was started");
    expect(store.experiments).toHaveLength(2);
  });

  it("keeps the same plan through a refusal, so a second press cannot start a second one", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    const region = await review();
    const start = await within(region).findByRole("button", { name: /^Start 12\strials$/ });
    store.refuse("evals.start", { code: "EVAL_INVALID", message: "no agent has that role" });
    fireEvent.click(start);
    await within(region).findByText("Nothing was started: no agent has that role");
    store.refuse("evals.start", undefined);
    fireEvent.click(start);
    await screen.findByText("Running");
    const sent = calls("evals.start") as { experimentId: string }[];
    expect(sent.map((one) => one.experimentId)).toEqual([experimentId(50), experimentId(50)]);
    expect(calls("evals.plan")).toHaveLength(1);
  });

  it("opens the experiment when the daemon took the start and only the answer was lost", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    const region = await review();
    store.lose("evals.start", true);
    fireEvent.click(await within(region).findByRole("button", { name: /^Start 12\strials$/ }));
    await grid();
    expect(announced()).toContain("Refund answers had started.");
    expect(document.body.textContent).not.toContain("Nothing was started");
    expect(calls("evals.start")).toHaveLength(1);
    expect(store.experiments).toHaveLength(3);
  });

  it("never says nothing started when nobody knows, and keeps to that experiment when left and sent again", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    let region = await review();
    store.lose("evals.start", true);
    store.refuse("evals.experiments.get", { code: "AGENT_TRANSPORT", message: "fetch failed" });
    fireEvent.click(await within(region).findByRole("button", { name: /^Start 12\strials$/ }));
    await within(region).findByText("It is not known whether this experiment started.");
    expect(announced()).toContain("It is not known whether this experiment started.");
    await waitFor(() => expect(text(region)).toContain("It could not be looked for"));
    expect(text(region)).not.toContain("Nothing was started");
    expect(text(region)).toContain(experimentId(50));
    expect(document.activeElement).toBe(region);

    // A plan made now would name another experiment. The person leaves, and comes back to this one.
    store.plan = planView({ experimentId: experimentId(51) });
    fireEvent.click(within(region).getByRole("button", { name: "Back" }));
    region = await review();
    expect(within(region).queryByRole("button", { name: /^Start 12\strials$/ })).toBeNull();
    expect(text(region)).toContain(experimentId(50));

    // A refusal of the second sending does not settle the first.
    store.refuse("evals.start", { code: "AUTH_FORBIDDEN", message: "no" });
    fireEvent.click(within(region).getByRole("button", { name: /^Send the same 12\strials again$/ }));
    await waitFor(() => expect(text(region)).toContain("Sending it again was refused"));
    expect(announced()).toMatch(/Sending it again was refused: .*It is not known whether this experiment started\./);
    expect(announced()).not.toContain("Nothing was started");
    expect(text(region)).toContain("It is not known whether this experiment started.");

    store.refuse("evals.start", undefined);
    store.lose("evals.start", false);
    store.refuse("evals.experiments.get", undefined);
    fireEvent.click(within(region).getByRole("button", { name: /^Send the same 12\strials again$/ }));
    await grid();
    const sent = calls("evals.start") as { experimentId: string }[];
    expect(sent.map((one) => one.experimentId)).toEqual(Array(3).fill(experimentId(50)));
    expect(store.experiments).toHaveLength(3);
  });

  it("says when the daemon has no such experiment, and offers a new plan only once the daemon refuses the old", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    const region = await review();
    store.refuse("evals.start", { code: "AGENT_TRANSPORT", message: "fetch failed" });
    fireEvent.click(await within(region).findByRole("button", { name: /^Start 12\strials$/ }));
    await waitFor(() => expect(text(region)).toContain("The daemon has no experiment with that id so far."));
    store.refuse("evals.start", undefined);
    store.plan = planView({ experimentId: experimentId(51), planRevision: digest(41), trials: 18, repeats: 3 });
    fireEvent.click(within(region).getByRole("button", { name: /^Send the same 12\strials again$/ }));
    await within(region).findByRole("button", { name: /^Start 18\strials$/ });
    expect(text(region)).toContain("so nothing was started");
    expect(store.experiments).toHaveLength(2);
  });

  it("remembers a start that lost its answer after the person had left the review", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    const region = await review();
    const start = await within(region).findByRole("button", { name: /^Start 12\strials$/ });
    store.refuse("evals.start", { code: "PROTOCOL_MESSAGE", message: "not a response" });
    fireEvent.click(start);
    fireEvent.click(within(region).getByRole("button", { name: /^(Back|Do not start)$/ }));
    const again = await review();
    await within(again).findByText("It is not known whether this experiment started.");
    expect(text(again)).toContain(experimentId(50));
  });

  it("goes back on Esc with nothing sent, and focus on the control that asked", async () => {
    mount({ deepLink: evalsUrl(SUITE_ID) });
    await review();
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape" });
    const asked = await button("Start an experiment…");
    await waitFor(() => expect(document.activeElement).toBe(asked));
    expect(calls("evals.start")).toEqual([]);
  });

  it("lists what stops a suite the daemon will not plan", async () => {
    mount({
      deepLink: evalsUrl(SUITE_ID),
      before: () =>
        store.refuse("evals.plan", {
          code: "EVAL_INVALID",
          message: "the suite cannot run",
          details: { issues: [{ path: "target.workflow", message: "no workflow support-answer" }] },
        }),
    });
    const region = await review();
    expect(text(await within(region).findByRole("list", { name: "Problems" }))).toContain("no workflow support-answer");
    expect(within(region).queryByRole("button", { name: /^Start/ })).toBeNull();
  });

  it("offers no act a read-only daemon does not list", async () => {
    mount({ deepLink: evalUrl(RUNNING_ID), methods: EVALS_READ_METHODS });
    await grid();
    expect(screen.queryByRole("button", { name: /Cancel experiment/ })).toBeNull();
    fireEvent.click(await button(/^Refund answers\s*suite$/));
    await screen.findAllByRole("option");
    expect(screen.queryByRole("button", { name: /Start an experiment/ })).toBeNull();
  });
});

describe("stopping one, and going on", () => {
  it("asks first with the safe answer focused, and cancels only on the second press", async () => {
    mount({ deepLink: evalUrl(RUNNING_ID) });
    fireEvent.click(await button("Cancel experiment…"));
    const question = screen.getByRole("group", { name: "Cancel this experiment?" });
    expect(text(document.activeElement)).toBe("Keep running");
    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    expect(screen.queryByRole("group", { name: "Cancel this experiment?" })).toBeNull();
    expect(calls("evals.cancel")).toEqual([]);
    expect(question.isConnected).toBe(false);

    fireEvent.click(await button("Cancel experiment…"));
    fireEvent.click(await button("Cancel experiment"));
    await waitFor(() => expect(text(pane())).toContain("Being cancelled"));
    expect(calls("evals.cancel")).toMatchObject([{ experimentId: RUNNING_ID, binding: expect.any(String) as string }]);
  });

  it("does not say an experiment was not cancelled, or not continued, when the answer was lost", async () => {
    mount({
      deepLink: evalUrl(RUNNING_ID),
      before: () => (store.experiments[1]!.experiment = { ...store.experiments[1]!.experiment, held: "stopped" }),
    });
    store.lose("evals.start", true);
    fireEvent.click(await button("Continue"));
    await waitFor(() => expect(text(pane())).toContain("No answer says whether it was continued: fetch failed"));
    store.lose("evals.cancel", true);
    fireEvent.click(await button("Cancel experiment…"));
    fireEvent.click(await button("Cancel experiment"));
    await waitFor(() => expect(text(pane())).toContain("No answer says whether it was cancelled: fetch failed"));
    // The page reads it again, so what the daemon did is on screen beside that.
    await waitFor(() => expect(text(pane())).toContain("Being cancelled"));
    expect(text(pane())).not.toContain("It was not");
  });

  it("withdraws the question when the experiment ends under it", async () => {
    mount({ deepLink: evalUrl(RUNNING_ID) });
    fireEvent.click(await button("Cancel experiment…"));
    act(() => store.change(RUNNING_ID, (one) => (one.experiment = { ...one.experiment, state: "completed" })));
    await waitFor(() => expect(screen.queryByRole("group", { name: "Cancel this experiment?" })).toBeNull());
  });

  it("continues a stopped one as the same experiment", async () => {
    mount({
      deepLink: evalUrl(RUNNING_ID),
      before: () => (store.experiments[1]!.experiment = { ...store.experiments[1]!.experiment, held: "stopped" }),
    });
    await screen.findByText("It has stopped, and goes on only when someone continues it.");
    fireEvent.click(await button("Continue"));
    await waitFor(() => expect(text(pane())).toContain("Running"));
    expect(calls("evals.start")).toMatchObject([{ experimentId: RUNNING_ID, suiteRevision: digest(1), trials: 2 }]);
  });

  it("sends no act shown under a grant the daemon has replaced", async () => {
    mount({ deepLink: evalUrl(RUNNING_ID) });
    fireEvent.click(await button("Cancel experiment…"));
    fake.rebind({ authority: 2 });
    fireEvent.click(await button("Cancel experiment"));
    await waitFor(() => expect(text(pane())).toContain("the connection to the daemon changed since this was shown"));
    expect(store.experiments[1]!.experiment.cancelling).toBeUndefined();
  });
});
