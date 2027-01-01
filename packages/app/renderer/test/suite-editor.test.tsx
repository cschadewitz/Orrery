// @vitest-environment happy-dom
/**
 * Making and changing an eval suite in the app (#2476), through the chrome that mounts it and over
 * files that behave as the daemon's do (`fixtures-suites.ts`).
 *
 * What is held is the issue's list: a suite goes from nothing to one that can be started without
 * leaving the app; what a person typed survives a refused save, a visit elsewhere and somebody
 * else's change; a problem stands beside its field; and a run becomes a case in a suite of its own
 * workflow.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { EVALS_EDIT_METHODS, type EvalsSuitesSaveParams } from "@orrery/protocol";
import { evalsEditUrl, evalsUrl, runUrl } from "../src/route-table.js";
import { hasScreenDrafts, hasUpdateDrafts } from "../src/update-drafts.js";
import { forgetSuiteDrafts } from "../src/evals/suite-drafts.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";
import { SUITE_ID, digest } from "./fixtures-evals.js";
import { FILE, installSuites, suiteDocument, type SuiteFiles } from "./fixtures-suites.js";
import { RUNS, RUN_DETAILS } from "./fixtures.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let store: SuiteFiles;
let h: Harness;

function mount(deepLink: string, before?: () => void, methods?: readonly string[]): void {
  fake = installBridge({ deepLink });
  teardown.push(fake.install());
  store = installSuites(fake, methods);
  before?.();
  h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  forgetSuiteDrafts();
  while (teardown.length) teardown.pop()?.();
});

const saves = (): EvalsSuitesSaveParams[] =>
  fake.calls.filter((call) => call.method === "evals.suites.save").map((call) => call.params as EvalsSuitesSaveParams);
const plain = (element: Element | null): string => (element?.textContent ?? "").replaceAll("\u00a0", " ");
const page = (): string => plain(document.querySelector(".orrery-main"));
/** In the page itself: the announcer says some of the same words. */
const shows = (words: string): Promise<void> => waitFor(() => expect(page()).toContain(words));
const button = (name: string | RegExp): Promise<HTMLElement> => screen.findByRole("button", { name });
/** A field by the key it writes, which is on screen beside its label. */
const field = async (path: string): Promise<HTMLInputElement> => {
  const label = await screen.findByText(path, { selector: ".orrery-field__path" });
  return document.getElementById(label.closest("label")!.htmlFor) as HTMLInputElement;
};
const type = async (path: string, value: string): Promise<void> =>
  void fireEvent.change(await field(path), { target: { value } });
const errorOf = async (path: string): Promise<string> =>
  plain((await field(path)).closest(".orrery-field")!.querySelector(".orrery-field__error"));

describe("a daemon that takes no changes to suites", () => {
  it("offers no way to make or edit one, and a link to the editor says why", async () => {
    mount(evalsUrl(SUITE_ID), undefined, []);
    await button("Start an experiment…");
    expect(screen.queryByRole("button", { name: "New suite…" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit" })).toBeNull();
    cleanup();
    mount(evalsEditUrl({ file: FILE }), undefined, []);
    await screen.findByText("Suites cannot be changed here");
    expect(fake.calls.some(({ method }) => (EVALS_EDIT_METHODS as readonly string[]).includes(method))).toBe(false);
  });
});

describe("a new suite", () => {
  it("goes from nothing to a suite that can be started", async () => {
    mount(evalsUrl());
    fireEvent.click(await button("New suite…"));
    await screen.findByRole("heading", { name: "New suite" });
    await type("name", "Shipping questions");
    expect((await field("id")).value).toBe("shipping-questions");
    /* Not a suite yet: the field says what it needs, and Save says why it waits. */
    await waitFor(async () => expect(await errorOf("target.workflow")).toBe("is needed"));
    expect((await button("Save")).getAttribute("title")).toBe("This is not a whole suite yet");

    await type("target.workflow", "support-answer");
    await type("cases.0.vars.question", "Where is my parcel?");
    await type("cases.0.vars.days", "3");
    fireEvent.click(await button("Add a version"));
    await type("variants.1.overrides.templatePack", "short");
    await waitFor(() => expect(page()).toContain("6 trials: 1 case × 2 versions × 3 repeats"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" }).getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(await button("Save"));

    await screen.findByRole("heading", { name: "Edit Shipping questions" });
    expect(saves()).toEqual([
      {
        binding: expect.any(String),
        file: "shipping-questions.yaml",
        expectedRevision: null,
        document: {
          name: "Shipping questions",
          id: "shipping-questions",
          target: { workflow: "support-answer" },
          variants: [{ id: "baseline" }, { id: "version-1", overrides: { templatePack: "short" } }],
          cases: [{ id: "case-1", vars: { question: "Where is my parcel?", days: 3 } }],
          graders: [{ id: "finishes", type: "outcome" }],
        },
      },
    ]);
    expect(hasUpdateDrafts()).toBe(false);
    fireEvent.click(await button("Open the suite"));
    await button("Start an experiment…");
  });

  it("keeps an id that was typed when the name changes", async () => {
    mount(evalsEditUrl({ create: true }));
    await type("id", "mine");
    await type("name", "Something else");
    expect((await field("id")).value).toBe("mine");
  });
});

describe("a suite that tests a prompt", () => {
  it("offers the values its cases lack, and saves what the form does not show as it was", async () => {
    const document = {
      ...suiteDocument(),
      target: { template: "support/answer", agent: { role: "writer" } },
      cases: [{ id: "late-refund", vars: { tone: "warm" }, artifacts: { policy: { text: "30 days" } } }],
      later: { kept: true },
    };
    mount(evalsEditUrl({ file: FILE }), () => {
      store.write(FILE, document);
      store.problems = (doc) =>
        JSON.stringify(doc).includes('"question"') ? [] : [{ path: "cases.0.vars.question", message: "is missing" }];
    });
    fireEvent.click(await button(/late-refund.*1\sproblem/));
    expect((await field("target.template")).value).toBe("support/answer");
    await waitFor(async () => expect(await errorOf("cases.0.vars.question")).toBe("is missing"));
    await type("cases.0.vars.question", "May I return it?");
    fireEvent.click(await button("Save"));
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect(saves()[0]!.document).toEqual({
      ...document,
      cases: [{ ...document.cases[0], vars: { tone: "warm", question: "May I return it?" } }],
    });
  });
});

describe("an existing suite", () => {
  const open = async (before?: () => void): Promise<void> => {
    mount(evalsEditUrl({ file: FILE }), before);
    await screen.findByRole("heading", { name: "Edit Refund answers" });
  };

  it("shows nothing to save until something is changed, and sends the whole document with its revision", async () => {
    await open();
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    expect((await field("id")).readOnly).toBe(true);
    await type("repeats", "4");
    await waitFor(() => expect(page()).toContain("16 trials"));
    expect(page()).toContain("1 change");
    fireEvent.click(await button("Save"));
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect(saves()[0]).toMatchObject({
      file: FILE,
      expectedRevision: digest(100),
      document: { ...suiteDocument(), repeats: 4 },
    });
    await waitFor(() => expect(screen.queryByRole("button", { name: "Save" })).toBeNull());
    expect(page()).toContain(`Saved to evals/${FILE}`);
    expect(document.activeElement?.tagName).not.toBe("BODY");
  });

  it("keeps the draft through a visit to another surface, and tells the update guard about it", async () => {
    await open();
    await type("description", "Half written");
    expect(hasUpdateDrafts()).toBe(true);
    fireEvent.click(await button("Runs"));
    fireEvent.click(await button("Evals"));
    fireEvent.click(await button(/^Refund answers.*Not saved$/));
    fireEvent.click(await button("Edit"));
    expect((await field("description")).value).toBe("Half written");
    fireEvent.click(await button("Discard"));
    expect((await field("description")).value).toBe("");
    expect(hasUpdateDrafts()).toBe(false);
  });

  it("keeps what was typed when somebody else changed the file, and Reload puts it on theirs", async () => {
    await open();
    await type("repeats", "5");
    await type("name", "Mine");
    store.write(FILE, { ...suiteDocument(), name: "Theirs", description: "Added meanwhile" });
    fireEvent.click(await button("Save"));
    await screen.findByText(/The file changed since you read it/);
    expect((await field("repeats")).value).toBe("5");
    expect(store.files.get(FILE)!.document["name"]).toBe("Theirs");

    fireEvent.click(await button("Reload"));
    await shows("both changed name: yours is what is here");
    expect((await field("description")).value).toBe("Added meanwhile");
    fireEvent.click(await button("Save"));
    await waitFor(() => expect(store.files.get(FILE)!.document).toMatchObject({ name: "Mine", repeats: 5 }));
    expect(store.files.get(FILE)!.document["description"]).toBe("Added meanwhile");
  });

  it("offers to make a file again that has gone", async () => {
    await open();
    await type("repeats", "5");
    store.files.delete(FILE);
    fireEvent.click(await button("Save"));
    fireEvent.click(await button("Reload"));
    await shows("is no longer there. Saving makes it again");
    fireEvent.click(await button("Save"));
    await waitFor(() => expect(saves().at(-1)).toMatchObject({ file: FILE, expectedRevision: null }));
    await waitFor(() => expect(store.files.get(FILE)!.document["repeats"]).toBe(5));
  });

  it("says a refusal in words, puts its problems beside their fields, and keeps the draft", async () => {
    await open();
    await type("description", "x");
    fake.fail("evals.suites.save", {
      code: "EVAL_INVALID",
      message: "a protected input's value cannot be written in a suite, so nothing was saved",
      details: { reason: "protected", issues: [{ path: "description", message: "is protected" }] },
    });
    fireEvent.click(await button("Save"));
    await waitFor(async () => expect(await errorOf("description")).toBe("is protected"));
    expect(page()).toContain("What you typed is still here");
    expect((await field("description")).value).toBe("x");
  });

  it("puts a problem beside its field, counts those of a closed entry, and loses none", async () => {
    await open(() => {
      store.problems = () => [
        { path: "cases.1.vars.question", message: "is too long" },
        { path: "variants.1", message: "changes nothing" },
        { path: "somewhere.else", message: "is odd" },
      ];
    });
    const gift = await button(/gift.*1\sproblem/);
    expect(gift.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(gift);
    expect(await errorOf("cases.1.vars.question")).toBe("is too long");
    /* Still there after the entry is drawn again by itself. */
    fireEvent.change(screen.getByRole("textbox", { name: "Name of another input" }), { target: { value: "z" } });
    expect(await errorOf("cases.1.vars.question")).toBe("is too long");
    expect(page()).toContain("somewhere.elseis odd");
    fireEvent.click(await button(/shorter-prompt.*1\sproblem/));
    expect(page()).toContain("changes nothing");
  });

  it("keeps text that is not a number, with what is wrong beside it", async () => {
    await open();
    await type("repeats", "4x");
    await waitFor(async () => expect(await errorOf("repeats")).toBe("expected a number"));
    expect((await field("repeats")).value).toBe("4x");
    expect(page()).toContain("not known until its repeats are a number");
  });

  it("offers a case what the workflow takes, and not a protected input", async () => {
    await open();
    fireEvent.click(await button(/late-refund/));
    expect((await field("cases.0.vars.question")).value).toBe("May I return it after 40 days?");
    expect((await field("cases.0.vars.tone")).tagName).toBe("SELECT");
    expect(screen.queryByText("cases.0.vars.apiKey")).toBeNull();
    expect(page()).toContain("Not offered here: apiKey");
    await type("cases.0.answers.approve", "send");
    await type("cases.0.vars.question", "");
    fireEvent.change(screen.getByRole("textbox", { name: "Name of another input" }), { target: { value: "extra" } });
    fireEvent.click(await button("Add an input"));
    await type("cases.0.vars.extra", '{"a": 1}');
    expect((await field("cases.0.vars.extra")).value).toBe('{"a": 1}');
    fireEvent.click(await button("Save"));
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect((saves()[0]!.document["cases"] as unknown[])[0]).toEqual({
      id: "late-refund",
      vars: { extra: { a: 1 } },
      answers: { approve: "send" },
    });
  });

  it("adds each kind of grader, with focus in its first field", async () => {
    await open();
    fireEvent.click(await button("Add a grader"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "A field of an artifact" }));
    const first = await field("graders.1.id");
    await waitFor(() => expect(document.activeElement).toBe(first));
    await type("graders.1.artifact", "review.json");
    await type("graders.1.field", "score");
    await type("graders.1", "range");
    await type("graders.1.min", "0.5");
    fireEvent.click(await button("Add a grader"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "A model reads it" }));
    await type("graders.2.rubric", "It cites the policy");
    await type("graders.2.artifacts", "answer.md\nnotes.md");
    await type("graders.2.agent", "role:writer");
    await type("graders.2.required", "no");
    fireEvent.click(await button("Save"));
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect((saves()[0]!.document["graders"] as unknown[]).slice(1)).toEqual([
      { id: "field-1", type: "field", artifact: "review.json", field: "score", min: 0.5 },
      {
        id: "judge-1",
        type: "judge",
        agent: { role: "writer" },
        rubric: "It cites the policy",
        artifacts: ["answer.md", "notes.md"],
        required: false,
      },
    ]);
  });

  it("moves a version to the front, and leaves focus on a row when one is removed", async () => {
    await open();
    fireEvent.click(await button(/shorter-prompt/));
    fireEvent.click(await button("Use another model for an agent"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "claude" }));
    expect((await field("variants.1.overrides.model.claude")).value).toBe("opus");
    fireEvent.click(await button("Compare the others with this one"));
    const versions = screen.getByRole("list", { name: "Versions" });
    expect(plain(versions.querySelector("li"))).toMatch(
      /^.shorter-promptclaude on opus, prompts from short · the others/,
    );
    fireEvent.click(within(versions).getByRole("button", { name: "Remove this version" }));
    await waitFor(() => expect(plain(document.activeElement)).toContain("current"));
    /* One version is left, and a suite has at least one. */
    fireEvent.click(document.activeElement!);
    expect(screen.queryByRole("button", { name: "Remove this version" })).toBeNull();
  });

  it("cannot save while the daemon is away, and still has the draft when it answers", async () => {
    await open();
    await type("description", "x");
    fake.connect({ ...fake.connection, state: "reconnecting" });
    await waitFor(async () => expect((await button("Save")).getAttribute("aria-disabled")).toBe("true"));
    fake.connect({ ...fake.connection, state: "live" });
    expect((await field("description")).value).toBe("x");
  });
});

describe("a save whose answer is lost", () => {
  const LOST = { code: "AGENT_TRANSPORT", message: "socket hang up" };
  type Save = (params: EvalsSuitesSaveParams) => unknown;
  /** The daemon does what `then` says, and its answer never arrives. */
  const loseAnswer = (then: Save): void =>
    fake.script({
      "evals.suites.save": (params: EvalsSuitesSaveParams) => {
        then(params);
        return { ok: false, error: LOST };
      },
    });
  const edit = async (): Promise<void> => {
    mount(evalsEditUrl({ file: FILE }));
    await screen.findByRole("heading", { name: "Edit Refund answers" });
    await type("repeats", "5");
  };
  const press = async (): Promise<void> => void fireEvent.click(await button("Save"));

  it("finds that the file has the changes, and says it was saved", async () => {
    await edit();
    loseAnswer(({ file, document }) => store.write(file, document));
    await press();
    await shows("it was saved");
    expect(page()).toContain("socket hang up");
    expect(page()).not.toContain("Nothing was saved");
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    expect(hasUpdateDrafts()).toBe(false);
  });

  it("finds that the file does not have them, and keeps them to save again", async () => {
    await edit();
    loseAnswer(() => undefined);
    await press();
    await shows("is as it was before, without your changes");
    expect((await field("repeats")).value).toBe("5");
    expect((await button("Save")).getAttribute("aria-disabled")).toBeNull();
  });

  it("finds somebody else's change, and offers to put the draft on it", async () => {
    await edit();
    loseAnswer(({ file }) => store.write(file, { ...suiteDocument(), description: "Theirs" }));
    await press();
    await shows("someone else changed it");
    fireEvent.click(await button("Reload"));
    await waitFor(async () => expect((await field("description")).value).toBe("Theirs"));
    expect((await field("repeats")).value).toBe("5");
  });

  it("says that nobody knows while the file cannot be read, saves nothing more, and looks again", async () => {
    await edit();
    let down = true;
    loseAnswer(({ file, document }) => store.write(file, document));
    const held = (): unknown => {
      const { n, document } = store.files.get(FILE)!;
      return { ok: true, result: { file: FILE, revision: digest(n), document } };
    };
    fake.script({
      "evals.suites.get": () => (down ? { ok: false, error: LOST } : held()),
    } as Parameters<typeof fake.script>[0]);
    await press();
    await shows("It is not known whether this was saved");
    await waitFor(async () => expect((await button("Look again")).getAttribute("aria-disabled")).toBeNull());
    expect((await button("Save")).getAttribute("aria-disabled")).toBe("true");
    /* It is still not known after a visit elsewhere. */
    fake.link(evalsUrl());
    await button("New suite…");
    fake.link(evalsEditUrl({ file: FILE }));
    await shows("It is not known whether this was saved");
    expect((await field("repeats")).value).toBe("5");
    down = false;
    fake.connect({ ...fake.connection, state: "reconnecting" });
    await waitFor(async () => expect((await button("Look again")).getAttribute("aria-disabled")).toBe("true"));
    fake.connect({ ...fake.connection, state: "live" });
    await shows("it was saved");
    expect(saves()).toHaveLength(1);
  });

  it("opens a new suite's file when it is there, and keeps the draft when it is not", async () => {
    mount(evalsEditUrl({ create: true }));
    await type("name", "Shipping");
    await type("target.workflow", "support-answer");
    loseAnswer(() => undefined);
    await waitFor(async () => expect((await button("Save")).getAttribute("aria-disabled")).toBeNull());
    await press();
    await shows("evals/shipping.yaml is not there");
    expect((await field("name")).value).toBe("Shipping");
    loseAnswer(({ file, document }) => store.write(file, document));
    await press();
    await screen.findByRole("heading", { name: "Edit Shipping" });
    expect(hasUpdateDrafts()).toBe(false);
  });

  it("keeps a draft when the daemon starts again, which gives it another instance", async () => {
    const connection = authoritativeDaemonTarget();
    let target = connection.read();
    const hear = new Set<() => void>();
    mount(evalsEditUrl({ file: FILE }), () => {
      fake.bridge.daemonConnection = {
        ...connection,
        read: () => target,
        subscribe: (listener) => {
          const on = (): void => listener(target);
          hear.add(on);
          return () => void hear.delete(on);
        },
      };
    });
    await screen.findByRole("heading", { name: "Edit Refund answers" });
    await type("repeats", "5");
    act(() => {
      target = { ...target, identity: { workspaceId: "workspace", instanceId: "restarted" } };
      for (const on of [...hear]) on();
    });
    await waitFor(async () => expect((await field("repeats")).value).toBe("5"));
    expect(page()).toContain("1 change");
    /* An app update waits for it, and a restarted daemon does not ask to discard it. */
    expect([hasUpdateDrafts(), hasScreenDrafts()]).toEqual([true, false]);
    fake.link(evalsUrl(SUITE_ID));
    await shows("You have changes to this suite that are not saved");
    await button(/Refund answers.*Not saved/);
    fireEvent.click(await button("Edit"));
    fireEvent.click(await button("Save"));
    await waitFor(() => expect(store.files.get(FILE)!.document["repeats"]).toBe(5));
  });
});

describe("a case from a run", () => {
  /** A finished run's detail, which the shared fixtures have only for a running one. */
  const finished = (): void => {
    const run = RUNS.find(({ id }) => id === "run-old")!;
    const detail = { ...RUN_DETAILS["run-parent"]!, run, steps: [], artifacts: [] };
    fake.script({ "runs.get": () => ({ ok: true, result: detail }) });
  };

  it("is offered on a finished run, and goes into a suite of its workflow", async () => {
    mount(runUrl("run-old"), finished);
    fireEvent.click(await button("Make an eval case…"));
    fireEvent.click(await button("Add it to Refund answers"));
    await screen.findByRole("heading", { name: "Edit Refund answers" });
    expect((await field("cases.2.vars.question")).value).toBe("Where is it?");
    expect(page()).toContain("apiKeyis protected, so its value was left out");
    expect(page()).toContain("The run started from uncommitted work.");
    expect(page()).toContain("1 change");
    expect(saves()).toEqual([]);
    fireEvent.click(await button("Hide this"));
    expect(page()).not.toContain("was made from a run");
  });

  it("starts a new suite, and adds to it rather than replacing it while it is unsaved", async () => {
    mount(evalsEditUrl({ fromRun: "run-old" }));
    fireEvent.click(await button("Start a new suite with it"));
    await screen.findByRole("heading", { name: "New suite" });
    expect((await field("target.workflow")).value).toBe("support-answer");
    expect((await field("cases.0.id")).value).toBe("from-run");
    await type("name", "From runs");
    fake.link(evalsEditUrl({ fromRun: "run-old" }));
    fireEvent.click(await button("Add it to the new suite you have not saved"));
    await screen.findByRole("heading", { name: "New suite" });
    expect((await field("name")).value).toBe("From runs");
    expect((await field("cases.1.id")).value).toBe("from-run-1");
  });

  it("is not offered by a daemon that takes no suites, and says why a run cannot be one", async () => {
    mount(runUrl("run-old"), finished, []);
    await screen.findByText(/Variables \(/);
    expect(screen.queryByRole("button", { name: "Make an eval case…" })).toBeNull();
    cleanup();
    mount(evalsEditUrl({ fromRun: "run-old" }), () =>
      fake.fail("evals.cases.fromRun", {
        code: "EVAL_INVALID",
        message: "this run cannot be a case: it has not finished",
      }),
    );
    await screen.findByText("This run cannot become a case");
    await screen.findByText(/it has not finished/);
  });
});
