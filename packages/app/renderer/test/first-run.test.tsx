// @vitest-environment happy-dom
/** Directory review controls and safe refusal handling, with no automatic setup, provider or launch. */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  FirstRunAgentCheck,
  FirstRunAgentChoice,
  FirstRunBridge,
  FirstRunStatus,
} from "../../src/first-run-contract.js";
import { FIRST_RUN_SAMPLE } from "../../src/first-run-sample.js";
import { FirstRunSection } from "../src/first-run/first-run-section.js";
import { reopenRefusal, setReopenRefusal } from "../src/first-run/reopen-binding.js";
import { useEscapeClosesTopLayer } from "../src/layers-context.js";
import { fakeBridge } from "./fake-bridge.js";
import { harness } from "./harness.js";
import { untrustedWriterReason } from "../../src/first-run-windows-reasons.js";
const teardown: (() => void)[] = [];
/** The one global `Esc`, which the chrome registers in the app and a section test must add. */
function Escape(): null {
  useEscapeClosesTopLayer();
  return null;
}
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  setReopenRefusal(undefined);
});
function setup(overrides: Partial<FirstRunBridge> = {}) {
  const fake = fakeBridge();
  let state: FirstRunStatus = { state: "selection-required", reason: "Explicit owned directories required." };
  const firstRun = {
    status: vi.fn<FirstRunBridge["status"]>(async () => ({ ok: true, result: state })),
    choose: vi.fn<FirstRunBridge["choose"]>(async () => {
      state = {
        state: "review",
        review: {
          id: "main-review",
          project: "/Sample α",
          workspace: "/App β",
          branch: "prepared",
          baseCommit: "base",
          sample: FIRST_RUN_SAMPLE,
          agentChoices: ["claude-acp", "none"],
        },
      };
      return { ok: true, result: state };
    }),
    prepare: vi.fn<FirstRunBridge["prepare"]>(async () => {
      state = { state: "prepared", project: "/Sample α", workspace: "/App β", sample: FIRST_RUN_SAMPLE };
      return { ok: true, result: state };
    }),
    connect: vi.fn<FirstRunBridge["connect"]>(async () => ({ ok: true, result: state })),
  } satisfies FirstRunBridge;
  Object.assign(firstRun, overrides);
  Object.assign(fake.bridge, { firstRun });
  teardown.push(fake.install());
  const h = harness();
  teardown.push(h.dispose);
  render(
    <h.Providers>
      <Escape />
      <FirstRunSection />
    </h.Providers>,
  );
  return { firstRun, h, fake };
}
it("requires explicit directory review, create and connect actions, and labels the remaining coding/provider gates", async () => {
  const f = setup();
  await screen.findByText("Explicit owned directories required.");
  expect(f.firstRun.choose).not.toHaveBeenCalled();
  expect(f.firstRun.prepare).not.toHaveBeenCalled();
  expect(f.firstRun.connect).not.toHaveBeenCalled();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
  expect(screen.getByLabelText("Selected directories").textContent).toContain("Project/Sample α");
  expect(screen.getByText(/orca-beta-local-check/)).toBeTruthy(); // rename-keep: the first-run sample's id, kept so existing workspaces still match

  expect(f.firstRun.prepare).not.toHaveBeenCalled();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Create reviewed sample files" })));
  expect(f.firstRun.prepare).toHaveBeenCalledExactlyOnceWith("main-review", "claude-acp");
  expect(f.firstRun.connect).not.toHaveBeenCalled();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Connect selected local workspace" })));
  expect(f.firstRun.connect).toHaveBeenCalledTimes(1);
  expect(
    screen.getByText(/The beta-first-job-v1 coding task and a real local-agent run require separate/),
  ).toBeTruthy();
});
describe("the agent choice (#1131)", () => {
  function review(agentChoices: FirstRunAgentChoice[], id = "agent-review") {
    return {
      ok: true as const,
      result: {
        state: "review" as const,
        review: {
          id,
          project: "/P",
          workspace: "/W",
          branch: "prepared",
          baseCommit: "base",
          sample: FIRST_RUN_SAMPLE,
          agentChoices,
        },
      },
    };
  }
  it("offers both Claude drivers with ACP selected, and sends the SDK driver when the person picks it", async () => {
    const f = setup();
    f.firstRun.choose.mockResolvedValueOnce(review(["claude-acp", "claude-sdk", "none"]));
    await screen.findByText("Explicit owned directories required.");
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
    const group = screen.getByRole("group", { name: "Agent" });
    const radios = within(group).getAllByRole<HTMLInputElement>("radio");
    expect(radios.map((r) => r.value)).toEqual(["claude-acp", "claude-sdk", "none"]);
    expect(within(group).getByRole<HTMLInputElement>("radio", { name: /Claude through ACP/ }).checked).toBe(true);
    const sdk = within(group).getByRole("radio", { name: /Claude Agent SDK \(experimental\)/ });
    expect(sdk.getAttribute("aria-describedby")).toBeTruthy();
    expect(document.getElementById(sdk.getAttribute("aria-describedby")!)?.textContent).toMatch(
      /Orrery never signs you in and does not check the sign-in now/,
    );
    await act(async () => fireEvent.click(sdk));
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Create reviewed sample files" })));
    expect(f.firstRun.prepare).toHaveBeenCalledExactlyOnceWith("agent-review", "claude-sdk");
  });
  it("keeps a pick for a retry of the same review, and starts each new review from ACP", async () => {
    const f = setup();
    f.firstRun.choose
      .mockResolvedValueOnce(review(["claude-acp", "claude-sdk", "none"], "first-review"))
      .mockResolvedValueOnce(review(["claude-acp", "claude-sdk", "none"], "second-review"));
    f.firstRun.prepare.mockResolvedValueOnce({
      ok: false,
      error: { code: "AGENT_TRANSPORT", message: "Refused once." },
    });
    await screen.findByText("Explicit owned directories required.");
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
    const sdk = () =>
      within(screen.getByRole("group", { name: "Agent" })).getByRole<HTMLInputElement>("radio", {
        name: /Claude Agent SDK/,
      });
    await act(async () => fireEvent.click(sdk()));
    // A refused write keeps the same review, and its pick.
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Create reviewed sample files" })));
    expect(f.firstRun.prepare).toHaveBeenLastCalledWith("first-review", "claude-sdk");
    expect(sdk().checked).toBe(true);
    // Other directories: a new review, which starts from ACP again.
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
    expect(sdk().checked).toBe(false);
    expect(
      within(screen.getByRole("group", { name: "Agent" })).getByRole<HTMLInputElement>("radio", {
        name: /Claude through ACP/,
      }).checked,
    ).toBe(true);
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Create reviewed sample files" })));
    expect(f.firstRun.prepare).toHaveBeenLastCalledWith("second-review", "claude-acp");
  });
  it("does not offer the SDK driver when setup did not find claude, and can write no agent", async () => {
    const f = setup();
    f.firstRun.choose.mockResolvedValueOnce(review(["claude-acp", "none"]));
    await screen.findByText("Explicit owned directories required.");
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
    const group = screen.getByRole("group", { name: "Agent" });
    expect(within(group).queryByRole("radio", { name: /Claude Agent SDK/ })).toBeNull();
    await act(async () => fireEvent.click(within(group).getByRole("radio", { name: /No agent yet/ })));
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Create reviewed sample files" })));
    expect(f.firstRun.prepare).toHaveBeenCalledExactlyOnceWith("agent-review", "none");
  });
});

it("keeps the selected review after a refused write and shows the reason main gave", async () => {
  const f = setup();
  await screen.findByText("Explicit owned directories required.");
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
  f.firstRun.prepare.mockResolvedValueOnce({
    ok: false,
    error: { code: "AGENT_TRANSPORT", message: "Main reason needle." },
  });
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Create reviewed sample files" })));
  expect(screen.getByText(/Setup was refused/)).toBeTruthy();
  expect(screen.getByText("Main reason needle.")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Create reviewed sample files" })).toBeTruthy();
  expect(f.firstRun.connect).not.toHaveBeenCalled();
});

it("says which folder Windows refused and why, not the generic could-not-verify text (#1217)", async () => {
  // The text main sends for the native check's untrusted-writer refusal (asserted on main's side in
  // first-run-windows-refusal.test.ts).
  const reason = untrustedWriterReason(true);
  const f = setup();
  await screen.findByText("Explicit owned directories required.");
  f.firstRun.choose.mockResolvedValueOnce({ ok: false, error: { code: "AGENT_TRANSPORT", message: reason } });
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
  expect(screen.getByText(/Setup was refused/)).toBeTruthy();
  expect(
    screen.getByText(/The project folder, or a folder above it, can be changed or deleted by another account\./),
  ).toBeTruthy();
  expect(screen.queryByText(/could not verify the selected directories/)).toBeNull();
});

it("keeps keyboard focus in the section when choosing directories replaces the Choose button", async () => {
  const f = setup();
  await screen.findByText("Explicit owned directories required.");
  const choose = screen.getByRole("button", { name: "Choose project and empty workspace" });
  choose.focus();
  expect(document.activeElement).toBe(choose);
  await act(async () => fireEvent.click(choose));
  expect(f.firstRun.choose).toHaveBeenCalledOnce();
  // The review step renders its own Choose button; the one that held focus is gone.
  expect(choose.isConnected).toBe(false);
  expect(document.activeElement).toBe(screen.getByRole("region", { name: "First-run project setup" }));
  // And from the review step, Create replaces the step again without dropping focus.
  const create = screen.getByRole("button", { name: "Create reviewed sample files" });
  create.focus();
  await act(async () => fireEvent.click(create));
  expect(create.isConnected).toBe(false);
  expect(document.activeElement).toBe(screen.getByRole("region", { name: "First-run project setup" }));
});

it("reviews Windows private child creation before passing the exact review to main", async () => {
  const f = setup();
  f.firstRun.choose.mockResolvedValueOnce({
    ok: true,
    result: {
      state: "review",
      review: {
        id: "windows-review",
        project: "C:\\Project",
        workspace: "C:\\Parent\\orrery-workspace-new",
        branch: "prepared",
        baseCommit: "base",
        sample: FIRST_RUN_SAMPLE,
        agentChoices: ["claude-acp", "none"],
        creation: { parent: "C:\\Parent", kind: "private-child" },
      },
    },
  });
  await screen.findByText("Explicit owned directories required.");
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
  expect(screen.getByText("C:\\Parent")).toBeTruthy();
  expect(screen.getByText(/Existing parent and project permissions stay unchanged/)).toBeTruthy();
  expect(f.firstRun.prepare).not.toHaveBeenCalled();
  await act(async () =>
    fireEvent.click(screen.getByRole("button", { name: "Create reviewed private workspace and sample files" })),
  );
  expect(f.firstRun.prepare).toHaveBeenCalledExactlyOnceWith("windows-review", "claude-acp");
  expect(f.firstRun.connect).not.toHaveBeenCalled();
});

it("requires explicit recovery preparation and reconciliation without connecting or resuming work", async () => {
  const requestId = "11111111-1111-4111-8111-111111111111";
  const prepared: FirstRunStatus = {
    state: "prepared",
    project: "/Sample α",
    workspace: "/App β",
    sample: FIRST_RUN_SAMPLE,
  };
  const prepareRecovery = vi.fn(async () => ({
    ok: true as const,
    result: { state: "recovery" as const, recovery: { state: "ready" as const, requestId } },
  }));
  const reconcileRecovery = vi.fn(async () => ({ ok: true as const, result: prepared }));
  const f = setup({ status: async () => ({ ok: true, result: prepared }), prepareRecovery, reconcileRecovery });
  await screen.findByRole("button", { name: "Review same-boot recovery" });
  expect(prepareRecovery).not.toHaveBeenCalled();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Review same-boot recovery" })));
  expect(prepareRecovery).toHaveBeenCalledOnce();
  expect(screen.getByText(/Recovery checks exclusive ownership/)).toBeTruthy();
  expect(reconcileRecovery).not.toHaveBeenCalled();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Reconcile same-boot ownership" })));
  expect(reconcileRecovery).toHaveBeenCalledExactlyOnceWith(requestId);
  expect(f.firstRun.connect).not.toHaveBeenCalled();
});
it("reviews executable availability and requires explicit saved-config binding without provider execution", async () => {
  const id = "22222222-2222-4222-8222-222222222222";
  const reviewConfiguration = vi.fn(async () => ({
    ok: true as const,
    result: {
      state: "configuration-review" as const,
      review: {
        id,
        revision: "synthetic revision",
        agentCount: 1,
        checks: [toolCheck("missing")],
      },
    },
  }));
  const bindConfiguration = vi.fn(async () => ({
    ok: true as const,
    result: { state: "prepared" as const, project: "/Sample α", workspace: "/App β", sample: FIRST_RUN_SAMPLE },
  }));
  const f = setup({ reviewConfiguration, bindConfiguration });
  await screen.findByRole("button", { name: "Review saved configuration for reopening" });
  expect(reviewConfiguration).not.toHaveBeenCalled();
  await act(async () =>
    fireEvent.click(screen.getByRole("button", { name: "Review saved configuration for reopening" })),
  );
  expect(screen.getByText(/Executable missing from the app PATH/)).toBeTruthy();
  expect(bindConfiguration).not.toHaveBeenCalled();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Bind reviewed saved configuration" })));
  expect(bindConfiguration).toHaveBeenCalledExactlyOnceWith(id);
  expect(f.firstRun.connect).not.toHaveBeenCalled();
});
it("clears the reopen notice once Dedicated project setup binds that save, and only that one (#2197)", async () => {
  const id = "22222222-2222-4222-8222-222222222222";
  const bindReviewed = async (revision: string) => {
    const bindConfiguration = vi.fn(async () => ({
      ok: true as const,
      result: { state: "prepared" as const, project: "/Sample α", workspace: "/App β", sample: FIRST_RUN_SAMPLE },
    }));
    setup({
      reviewConfiguration: vi.fn(async () => ({
        ok: true as const,
        result: {
          state: "configuration-review" as const,
          review: { id, revision, agentCount: 1, checks: [toolCheck("missing")] },
        },
      })),
      bindConfiguration,
    });
    await act(async () =>
      fireEvent.click(await screen.findByRole("button", { name: "Review saved configuration for reopening" })),
    );
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Bind reviewed saved configuration" })));
    expect(bindConfiguration).toHaveBeenCalledExactlyOnceWith(id);
    cleanup();
    while (teardown.length) teardown.pop()?.();
  };
  // A save outside Settings left revision "saved" unbound, as keepReopenable records it.
  const refused = {
    text: "Saved, but not bound for reopening: …",
    revision: "saved",
    path: "/App β/orrery.config.yaml",
  };
  setReopenRefusal(refused);
  // Binding some other revision is not that recovery: the notice stays.
  await bindReviewed("other");
  expect(reopenRefusal()).toBe(refused.text);
  // Binding the refused revision of that workspace is: it clears.
  await bindReviewed("saved");
  expect(reopenRefusal()).toBeUndefined();
});
it("shows an unexpected Bind failure's code with only Bind's own recovery instruction (#1839)", async () => {
  const id = "22222222-2222-4222-8222-222222222222";
  const reviewConfiguration = vi.fn(async () => ({
    ok: true as const,
    result: {
      state: "configuration-review" as const,
      review: { id, revision: "synthetic revision", agentCount: 1, checks: [toolCheck("missing")] },
    },
  }));
  const bindConfiguration = vi.fn(async () => ({
    ok: false as const,
    error: {
      code: "AGENT_TRANSPORT",
      message:
        "Binding the reviewed saved configuration did not complete (FIRST_RUN_WINDOWS_UNAVAILABLE). Existing files were preserved.",
    },
  }));
  setup({ reviewConfiguration, bindConfiguration });
  await act(async () =>
    fireEvent.click(await screen.findByRole("button", { name: "Review saved configuration for reopening" })),
  );
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Bind reviewed saved configuration" })));
  // The refusal shown for this Bind: the main process's reason, then Bind's one recovery instruction.
  const text = document.querySelector(".orrery-first-run__refusal")?.textContent ?? "";
  expect(text).toContain("(FIRST_RUN_WINDOWS_UNAVAILABLE)");
  expect(text).toContain("Keep the existing workspace and ownership evidence.");
  expect(text.split("Read setup again").length - 1).toBe(1);
  expect(text).not.toContain("fresh empty workspace");
});
it("shows fixed recovery instructions while withholding arbitrary native error text", async () => {
  const f = setup();
  await screen.findByText("Explicit owned directories required.");
  f.firstRun.choose.mockResolvedValueOnce({
    ok: false,
    error: {
      code: "AGENT_TRANSPORT",
      message: "Local startup ownership requires reconciliation. private secret needle",
    },
  });
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Choose project and empty workspace" })));
  expect(screen.getByText(/Review same-boot recovery, then reconcile when the owned writer has exited/)).toBeTruthy();
  expect(screen.queryByText(/private secret needle/)).toBeNull();
});

describe("marking the previous session ended after a restart", () => {
  const attemptId = "33333333-3333-4333-8333-333333333333";
  const prepared: FirstRunStatus = {
    state: "prepared",
    project: "/Sample α",
    workspace: "/App β",
    sample: FIRST_RUN_SAMPLE,
  };
  const previousBoot = (endPreviousSession: NonNullable<FirstRunBridge["endPreviousSession"]>) =>
    setup({
      status: async () => ({
        ok: true,
        result: { state: "recovery", recovery: { state: "previous-boot", attemptId } },
      }),
      endPreviousSession,
    });
  const key = (name: string) => fireEvent.keyDown(document.activeElement ?? window, { key: name, code: name });
  const trigger = () => screen.getByRole("button", { name: "Mark previous session ended" });
  const arm = async () => {
    act(() => trigger().focus());
    await act(async () => fireEvent.click(trigger()));
    return within(screen.getByRole("group", { name: "Mark the previous session ended?" }));
  };

  it("asks on its own row, Keep first and focused, and sends nothing until Confirm", async () => {
    const endPreviousSession = vi.fn(async () => ({ ok: true as const, result: prepared }));
    const f = previousBoot(endPreviousSession);
    await screen.findByText("The last session ended without closing cleanly, before this computer restarted.");
    // The same-boot actions do not apply to it.
    expect(screen.queryByRole("button", { name: "Reconcile same-boot ownership" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Review same-boot recovery" })).toBeNull();
    const group = await arm();
    const [keep, confirm] = group.getAllByRole("button");
    expect(keep!.textContent).toBe("Keep");
    expect(document.activeElement).toBe(keep);
    expect(confirm!.textContent).toBe("✕ Confirm previous session ended");
    expect(confirm!.className).toContain("orrery-btn--danger");
    expect(screen.getByText(/This cannot be undone/)).toBeTruthy();
    expect(f.h.layers.top()?.name).toBe("previous-session-confirm");
    key("Escape");
    expect(f.h.layers.depth).toBe(0);
    expect(document.activeElement).toBe(trigger());
    await act(async () => fireEvent.click((await arm()).getByRole("button", { name: "Keep" })));
    expect(document.activeElement).toBe(trigger());
    expect(screen.queryByRole("group", { name: "Mark the previous session ended?" })).toBeNull();
    expect(endPreviousSession).not.toHaveBeenCalled();
    await act(async () =>
      fireEvent.click((await arm()).getByRole("button", { name: "Confirm previous session ended" })),
    );
    expect(endPreviousSession).toHaveBeenCalledExactlyOnceWith(attemptId);
    expect(screen.getByText(/Previous session marked ended/)).toBeTruthy();
    // The row left with focus in it: focus goes to the setup region, never the page body.
    expect(document.activeElement).toBe(screen.getByRole("region", { name: "First-run project setup" }));
    expect(screen.getByRole("button", { name: "Connect selected local workspace" })).toBeTruthy();
    expect(f.firstRun.connect).not.toHaveBeenCalled();
  });

  it("keeps the question after a refusal and shows the reason main gave beside its own guidance", async () => {
    const endPreviousSession = vi.fn(async () => ({
      ok: false as const,
      error: { code: "AGENT_TRANSPORT" as const, message: "Main reason needle." },
    }));
    previousBoot(endPreviousSession);
    await screen.findByRole("button", { name: "Mark previous session ended" });
    await act(async () =>
      fireEvent.click((await arm()).getByRole("button", { name: "Confirm previous session ended" })),
    );
    expect(endPreviousSession).toHaveBeenCalledOnce();
    expect(screen.getByText(/The previous session was not marked ended/)).toBeTruthy();
    expect(screen.getByText("Main reason needle.")).toBeTruthy();
    expect(document.activeElement).toBe(trigger());
  });
});

function toolCheck(state: FirstRunAgentCheck["state"]): FirstRunAgentCheck {
  return {
    agentId: "local",
    state,
    evidence: {
      configuredRoute: "codex-acp-candidate",
      support: "unknown",
      version: "unknown",
      architecture: state === "architecture" ? "mismatch" : "unknown",
      acp: "not-checked",
      signIn: "unknown",
      exactCommand: "unsupported",
    },
  };
}
function configReview(state: FirstRunAgentCheck["state"] = "handshake-required"): FirstRunStatus {
  return {
    state: "configuration-review",
    review: {
      id: "review-handle",
      revision: "saved revision",
      agentCount: 1,
      checks: [toolCheck(state)],
    },
  };
}
function pendingStatus() {
  let resolve!: (result: Awaited<ReturnType<FirstRunBridge["status"]>>) => void;
  const promise = new Promise<Awaited<ReturnType<FirstRunBridge["status"]>>>((finish) => {
    resolve = finish;
  });
  return { promise, resolve };
}
it.each([
  ["missing", "Not found. Executable missing from the app PATH"],
  ["unavailable", "Something is there that could not be read as a program."],
  ["architecture", "Found, but built for another processor."],
  ["handshake-required", "Found. Executable file observed"],
] as const)(
  "says the %s check in one line per agent, with no line that is always the same (#1370)",
  async (state, line) => {
    setup({ status: async () => ({ ok: true, result: configReview(state) }), bindConfiguration: vi.fn() });
    const item = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(`[data-agent-check="${state}"]`);
      if (!found) throw new Error("no check line yet");
      return found;
    });
    expect(item.textContent).toContain("local");
    expect(item.textContent).toContain(line);
    expect(document.querySelectorAll("[data-agent-check]")).toHaveLength(1);
    // The constants are gone: they said the same thing for every agent on every computer.
    for (const constant of [/Agent\/version support/, /ACP: not checked/, /Sign-in: unknown/, /Exact-command approval/])
      expect(screen.queryByText(constant)).toBeNull();
  },
);
it("shows a Claude Agent SDK agent on Windows as unsupported, pointing to ACP, with no sign-in or handshake advice (#1320 review)", async () => {
  const check: FirstRunAgentCheck = {
    ...toolCheck("unsupported"),
    evidence: { ...toolCheck("unsupported").evidence, configuredRoute: "claude-agent-sdk-candidate" },
  };
  const status: FirstRunStatus = {
    state: "configuration-review",
    review: { id: "review-handle", revision: "saved revision", agentCount: 1, checks: [check] },
  };
  setup({ status: async () => ({ ok: true, result: status }), bindConfiguration: vi.fn() });
  const recovery = await screen.findByText(/not available on Windows/);
  expect(recovery.textContent).toMatch(/Use the ACP route \(claude-agent-acp\) here instead/);
  // The agent's entry is only the way out: no route, sign-in or handshake advice.
  const entry = recovery.parentElement!;
  expect(entry.textContent).not.toMatch(/sign-in|sign in|handshake|claude auth login/i);
  expect(screen.queryByText(/If sign-in is required or expired/)).toBeNull();
});
it.each([
  [{ state: "pinned", version: "0.171.0" } as const, /match Codex 0\.171\.0, a build Orrery pinned/],
  [{ state: "unpinned" } as const, /not a Codex build Orrery pinned for this platform, so Orrery will not start it/],
  [{ state: "unreadable" } as const, /could not be read to the end/],
  [{ state: "no-platform-pin" } as const, /Orrery pinned no Codex build for this platform/],
])("labels the Codex app-server driver experimental and shows its caveats and pin (%o)", async (pin, pinText) => {
  const check = toolCheck("handshake-required");
  const review = configReview();
  if (review.state !== "configuration-review") throw new Error("unreachable");
  review.review.checks = [
    { ...check, evidence: { ...check.evidence, configuredRoute: "codex-app-server-candidate", codexPin: pin } },
  ];
  setup({ status: async () => ({ ok: true, result: review }), bindConfiguration: vi.fn() });
  const note = await screen.findByText(/driver: codex-app-server, an experimental route that is off by default/);
  // the merged #1703 behaviour: a default-off, local-only experiment on a pinned build, not "not yet available"
  expect(note.textContent).toMatch(/opens it on this computer only, never on an SSH or other host/);
  expect(note.textContent).toMatch(/native codex binary of a version Orrery pinned/);
  expect(note.textContent).toMatch(/claims no support tier and is not a guard/);
  expect(note.textContent).toMatch(/neither checks the sign-in nor starts Codex/);
  expect(note.textContent).not.toMatch(/not yet available|until the route is qualified/);
  expect(note.textContent).toMatch(/Sign in with `codex login` yourself/);
  expect(screen.getByText(pinText)).toBeTruthy();
  // the caveats come with the driver, before anyone relies on it
  const caveats = screen.getByText(/^Experimental\./);
  expect(caveats.textContent).toMatch(/a unix socket, a local\s+port or a named pipe/);
  expect(caveats.textContent).toMatch(/for developers and tests only[\s\S]*lets a call through when the hook fails/);
  expect(caveats.textContent).toMatch(/Cancelling a turn does not prove a running command stopped/);
});
it.each(["missing", "unavailable", "architecture"] as const)(
  "shows the Codex app-server caveats for the configured route with no pin result (%s)",
  async (state) => {
    const check = toolCheck(state);
    const review = configReview(state);
    if (review.state !== "configuration-review") throw new Error("unreachable");
    review.review.checks = [
      { ...check, evidence: { ...check.evidence, configuredRoute: "codex-app-server-candidate" } },
    ];
    setup({ status: async () => ({ ok: true, result: review }), bindConfiguration: vi.fn() });
    await screen.findByText(/driver: codex-app-server, an experimental route that is off by default/);
    const caveats = screen.getByText(/^Experimental\./);
    expect(caveats.textContent).toMatch(/a unix socket, a local\s+port or a named pipe/);
    expect(caveats.textContent).toMatch(/for developers and tests only[\s\S]*lets a call through when the hook fails/);
    expect(caveats.textContent).toMatch(/Cancelling a turn does not prove a running command stopped/);
    expect(screen.queryByText(/Codex pin:/)).toBeNull();
  },
);
it("shows no Codex app-server caveats for another route", async () => {
  setup({ status: async () => ({ ok: true, result: configReview() }), bindConfiguration: vi.fn() });
  await screen.findByText(/Executable file observed/);
  expect(screen.queryByText(/^Experimental\./)).toBeNull();
  expect(screen.queryByText(/Codex pin:/)).toBeNull();
});
it("cancels a configuration review without binding or connecting and restores section focus", async () => {
  const cancelConfigurationReview = vi.fn(async () => ({
    ok: true as const,
    result: { state: "selection-required" as const, reason: "Saved selection retained." },
  }));
  const bindConfiguration = vi.fn();
  const f = setup({
    status: async () => ({ ok: true, result: configReview() }),
    cancelConfigurationReview,
    bindConfiguration,
  });
  const cancel = await screen.findByRole("button", { name: "Cancel configuration review" });
  cancel.focus();
  await act(async () => fireEvent.click(cancel));
  expect(cancelConfigurationReview).toHaveBeenCalledOnce();
  expect(bindConfiguration).not.toHaveBeenCalled();
  expect(f.firstRun.connect).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: "Bind reviewed saved configuration" })).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole("region", { name: "First-run project setup" }));
  expect(screen.getByText(/Configuration review cancelled/)).toBeTruthy();
});
it("retires stale evidence on failed rereview, shows the reason and permits explicit retry", async () => {
  const reviewConfiguration = vi
    .fn<NonNullable<FirstRunBridge["reviewConfiguration"]>>()
    .mockResolvedValueOnce({ ok: false, error: { code: "AGENT_TRANSPORT", message: "Main reason needle." } })
    .mockResolvedValueOnce({ ok: true, result: configReview("missing") });
  const bindConfiguration = vi.fn();
  setup({ status: async () => ({ ok: true, result: configReview() }), reviewConfiguration, bindConfiguration });
  const review = await screen.findByRole("button", { name: "Review saved configuration for reopening" });
  await act(async () => fireEvent.click(review));
  expect(screen.getByText(/Configuration review could not complete/)).toBeTruthy();
  expect(screen.getByText("Main reason needle.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Bind reviewed saved configuration" })).toBeNull();
  await act(async () => fireEvent.click(review));
  expect(screen.getByText(/Executable missing from the app PATH/)).toBeTruthy();
  expect(bindConfiguration).not.toHaveBeenCalled();
});
it.each(["initial", "workspace"])("retires a queued %s status review before its render commits", async (read) => {
  const status = pendingStatus();
  const readStatus = vi.fn<FirstRunBridge["status"]>(() => status.promise);
  if (read === "workspace") readStatus.mockResolvedValueOnce({ ok: true, result: configReview() });
  const reviewConfiguration = vi.fn<NonNullable<FirstRunBridge["reviewConfiguration"]>>().mockResolvedValue({
    ok: false,
    error: { code: "AGENT_TRANSPORT", message: "Main reason needle." },
  });
  const bindConfiguration = vi.fn();
  const f = setup({ status: readStatus, reviewConfiguration, bindConfiguration });
  if (read === "workspace") {
    await screen.findByRole("button", { name: "Bind reviewed saved configuration" });
    await act(async () => {
      await f.fake.bridge.workspace.connectLive();
    });
  }
  const review = screen.getByRole("button", { name: "Review saved configuration for reopening" });
  await act(async () => {
    status.resolve({ ok: true, result: configReview() });
    // Run the status continuation, queuing its state update without committing a new handler yet.
    await status.promise;
    expect(screen.queryByRole("button", { name: "Bind reviewed saved configuration" })).toBeNull();
    fireEvent.click(review);
  });
  expect(reviewConfiguration).toHaveBeenCalledOnce();
  expect(screen.getByText(/Configuration review could not complete/)).toBeTruthy();
  expect(screen.getByText("Main reason needle.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Bind reviewed saved configuration" })).toBeNull();
  expect(screen.queryByText(/Executable file observed/)).toBeNull();
  expect(bindConfiguration).not.toHaveBeenCalled();
});
it("ignores a pending status review that completes after a failed rereview", async () => {
  const status = pendingStatus();
  const reviewConfiguration = vi
    .fn<NonNullable<FirstRunBridge["reviewConfiguration"]>>()
    .mockResolvedValueOnce({ ok: false, error: { code: "AGENT_TRANSPORT", message: "Main reason needle." } })
    .mockResolvedValueOnce({ ok: true, result: configReview("missing") });
  const bindConfiguration = vi.fn();
  setup({ status: () => status.promise, reviewConfiguration, bindConfiguration });
  const review = screen.getByRole("button", { name: "Review saved configuration for reopening" });
  await act(async () => fireEvent.click(review));
  await act(async () => status.resolve({ ok: true, result: configReview() }));
  expect(screen.getByText(/Configuration review could not complete/)).toBeTruthy();
  expect(screen.getByText("Main reason needle.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Bind reviewed saved configuration" })).toBeNull();
  expect(screen.queryByText(/Executable file observed/)).toBeNull();
  await act(async () => fireEvent.click(review));
  expect(screen.getByText(/Executable missing from the app PATH/)).toBeTruthy();
  expect(reviewConfiguration).toHaveBeenCalledTimes(2);
  expect(bindConfiguration).not.toHaveBeenCalled();
});
it("ignores a late configuration review after the workspace changes", async () => {
  let finish!: (result: Awaited<ReturnType<NonNullable<FirstRunBridge["reviewConfiguration"]>>>) => void;
  const reviewConfiguration = vi.fn(
    () =>
      new Promise<Awaited<ReturnType<NonNullable<FirstRunBridge["reviewConfiguration"]>>>>((resolve) => {
        finish = resolve;
      }),
  );
  const f = setup({ reviewConfiguration, bindConfiguration: vi.fn() });
  await screen.findByText("Explicit owned directories required.");
  await act(async () =>
    fireEvent.click(screen.getByRole("button", { name: "Review saved configuration for reopening" })),
  );
  await act(async () => {
    await f.fake.bridge.workspace.connectLive();
  });
  await act(async () => {
    finish({ ok: true, result: configReview() });
  });
  expect(screen.queryByRole("button", { name: "Bind reviewed saved configuration" })).toBeNull();
  expect(screen.queryByText(/Executable file observed/)).toBeNull();
});

it("preserves ownership reconciliation guidance when configuration review is refused", async () => {
  const reviewConfiguration = vi.fn<NonNullable<FirstRunBridge["reviewConfiguration"]>>().mockResolvedValue({
    ok: false,
    error: { code: "AGENT_TRANSPORT", message: "Local startup ownership requires reconciliation. private needle" },
  });
  setup({ reviewConfiguration });
  const review = await screen.findByRole("button", { name: "Review saved configuration for reopening" });
  await act(async () => fireEvent.click(review));
  expect(screen.getByText(/Review same-boot recovery, then reconcile when the owned writer has exited/)).toBeTruthy();
  expect(screen.queryByText(/private needle/)).toBeNull();
});

it("keeps an uncertain binding outcome explicit and requires fresh review before retry", async () => {
  const bindConfiguration = vi.fn<NonNullable<FirstRunBridge["bindConfiguration"]>>().mockResolvedValue({
    ok: false,
    error: { code: "AGENT_TRANSPORT", message: "Main reason needle." },
  });
  setup({ status: async () => ({ ok: true, result: configReview() }), bindConfiguration });
  const bind = await screen.findByRole("button", { name: "Bind reviewed saved configuration" });
  await act(async () => fireEvent.click(bind));
  expect(screen.getByText(/Configuration binding could not be confirmed/)).toBeTruthy();
  expect(screen.getByText("Main reason needle.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Bind reviewed saved configuration" })).toBeNull();
});
