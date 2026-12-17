// @vitest-environment happy-dom
/**
 * The coordinator's enrollment of a remote on the Config surface (#1898): shown only for a row the
 * daemon sends with `purposes.coordinator` (the incubating flag on there); Enroll for the coordinator sends
 * `purpose: "coordinator"` with the reviewed binding and the typed host key, never a credential; and
 * nothing is offered where the remote cannot issue the credential.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import {
  RemotesListResultSchema,
  type RemotePurposeEnrollmentView,
  type RemotesEnrollParams,
  type RemotesListResult,
  type RemoteView,
} from "@orrery/protocol";
import { RemotesSection } from "../src/config/remotes-section.js";
import { coordinatorLine, coordinatorWord } from "../src/config/remote-coordinator-enroll.js";
import { AS_OF, HELLO } from "./fixtures.js";
import { harness, installBridge } from "./harness.js";

const KEY = `SHA256:${"k".repeat(43)}`;
const BINDING = `sha256:${"b".repeat(64)}`;
const ENROLLED: RemotePurposeEnrollmentView = {
  state: "enrolled",
  workspaceId: "w-remote",
  principalId: "coordinator-w-here",
  credentialId: "abcdefghijkl",
  enrolledAt: "2026-12-11T06:00:00.000Z",
  routeCurrent: true,
  expiresAt: "2027-03-11T06:00:00.000Z",
};
const remote = (over: Partial<RemoteView> = {}): RemoteView => ({
  id: "build-box",
  name: "Build box",
  destination: "ci@build.example",
  workflows: [],
  pinned: [],
  jumpPinned: [],
  credentialSaved: false,
  enrollment: { state: "none" },
  ...over,
});
const listing = (remotes: RemoteView[], canIssue = true): RemotesListResult =>
  RemotesListResultSchema.parse({ remotes, canIssue });

const restores: (() => void)[] = [];
afterEach(() => {
  cleanup();
  for (const restore of restores.splice(0)) restore();
});

const METHODS = [...(HELLO.methods ?? []), "remotes.list", "remotes.enroll"];

function show(
  answer: RemotesListResult,
  options: {
    methods?: readonly string[];
    enrolled?: RemoteView | { error: string };
    binding?: "ok" | "failed";
    warnings?: string[];
  } = {},
) {
  const fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [...(options.methods ?? METHODS)],
    },
  });
  restores.push(fake.install());
  const sent: RemotesEnrollParams[] = [];
  (fake.bridge as { remotes?: unknown }).remotes = {
    list: async () => ({ ok: true, result: answer }),
    ...(options.binding
      ? {
          binding: async () =>
            options.binding === "ok"
              ? { ok: true, result: { remote: answer.remotes[0], binding: BINDING } }
              : { ok: false, error: { code: "CONFIG_INVALID", message: "gone" } },
        }
      : {}),
    enroll: async (params: RemotesEnrollParams) => {
      sent.push(params);
      const enrolled = options.enrolled;
      if (!enrolled || "error" in enrolled)
        return { ok: false, error: { code: "DELEGATION_REFUSED", message: enrolled?.error ?? "refused" } };
      return { ok: true, result: { remote: enrolled, warnings: options.warnings ?? [] } };
    },
  };
  const { Providers } = harness();
  render(
    <Providers>
      <RemotesSection />
    </Providers>,
  );
  return { sent };
}

const row = () => waitFor(() => screen.getByText("Build box").closest("[data-remote]") as HTMLElement);

describe("#1898 the coordinator's enrollment on Remote daemons", () => {
  it("is not shown for a row without a coordinator view", async () => {
    show(listing([remote()]));
    const r = await row();
    expect(r.querySelector("[data-remote-coordinator]")).toBeNull();
    expect(within(r).queryByRole("button", { name: /for the coordinator/ })).toBeNull();
  });

  it("enrolls with purpose coordinator and the typed key, never a credential, and shows the record", async () => {
    const after = remote({ pinned: [KEY], purposes: { coordinator: ENROLLED } });
    const { sent } = show(listing([remote({ purposes: { coordinator: { state: "none" } } })]), {
      enrolled: after,
      warnings: ["an older credential is still to be revoked"],
    });
    const r = await row();
    expect(r.querySelector("[data-remote-coordinator]")?.getAttribute("data-remote-coordinator")).toBe("none");
    fireEvent.click(within(r).getByRole("button", { name: "Enroll build-box for the coordinator" }));
    const form = screen.getByRole("form", { name: "Enroll remote build-box for the coordinator" });
    const submit = within(form).getByRole("button", { name: "Enroll for the coordinator" });
    expect(submit.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(submit);
    expect(sent).toEqual([]);
    expect(within(form).queryByLabelText(/Credential/)).toBeNull();
    fireEvent.change(within(form).getByLabelText(/Host key fingerprint/), { target: { value: ` ${KEY} ` } });
    fireEvent.click(within(form).getByRole("button", { name: "Enroll for the coordinator" }));
    await waitFor(() =>
      expect(sent).toEqual([{ id: "build-box", purpose: "coordinator", hostKeys: [KEY], jumpHostKeys: [] }]),
    );
    await waitFor(() => expect(screen.getByText(/read-only credential abcdefghijkl, expires 2027-03-11/)).toBeTruthy());
    expect(screen.getByText("an older credential is still to be revoked")).toBeTruthy();
    expect(screen.queryByRole("form", { name: /for the coordinator/ })).toBeNull();
  });

  it("enrolls the reviewed binding again with rotate, and shows a refusal on the form", async () => {
    const enrolled = remote({ pinned: [KEY], purposes: { coordinator: ENROLLED } });
    const { sent } = show(listing([enrolled]), {
      methods: [...METHODS, "remotes.binding"],
      binding: "ok",
      enrolled: { error: "The remote changed since you reviewed it." },
    });
    const r = await row();
    fireEvent.click(within(r).getByRole("button", { name: "Enroll build-box for the coordinator again" }));
    const form = screen.getByRole("form", { name: "Enroll remote build-box for the coordinator" });
    // Pinned already: no key asked for.
    expect(within(form).queryByLabelText(/Host key fingerprint/)).toBeNull();
    fireEvent.click(within(form).getByLabelText(/Issue a new coordinator credential/));
    const submit = within(form).getByRole("button", { name: "Enroll for the coordinator" });
    await waitFor(() => expect(submit.getAttribute("aria-disabled")).not.toBe("true"));
    fireEvent.click(submit);
    await waitFor(() =>
      expect(sent).toEqual([
        { id: "build-box", purpose: "coordinator", expect: BINDING, hostKeys: [], jumpHostKeys: [], rotate: true },
      ]),
    );
    await waitFor(() => expect(within(form).getByText("The remote changed since you reviewed it.")).toBeTruthy());
    fireEvent.click(within(form).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("form", { name: /for the coordinator/ })).toBeNull();
  });

  it("asks for the jump host's key too, and waits on a binding that could not be read", async () => {
    show(listing([remote({ jump: "jump.example", purposes: { coordinator: { state: "none" } } })]), {
      methods: [...METHODS, "remotes.binding"],
      binding: "failed",
    });
    const r = await row();
    fireEvent.click(within(r).getByRole("button", { name: "Enroll build-box for the coordinator" }));
    const form = screen.getByRole("form", { name: "Enroll remote build-box for the coordinator" });
    expect(within(form).getByLabelText(/Jump host key fingerprint/)).toBeTruthy();
    fireEvent.change(within(form).getByLabelText(/^Host key fingerprint/), { target: { value: KEY } });
    fireEvent.change(within(form).getByLabelText(/Jump host key fingerprint/), { target: { value: KEY } });
    const submit = within(form).getByRole("button", { name: "Enroll for the coordinator" });
    await waitFor(() => expect(submit.getAttribute("aria-disabled")).toBe("true"));
  });

  it("offers nothing where the remote cannot issue the credential", async () => {
    show(listing([remote({ purposes: { coordinator: { state: "none" } } })], false));
    const r = await row();
    expect(within(r).getByText(/a coordinator credential is never pasted/)).toBeTruthy();
    expect(within(r).queryByRole("button", { name: /for the coordinator/ })).toBeNull();
  });

  it("words each state", () => {
    expect(coordinatorWord({ state: "none" })).toBe("not enrolled");
    expect(coordinatorWord({ state: "unreadable" })).toBe("record unreadable");
    expect(coordinatorWord(ENROLLED)).toBe("enrolled");
    expect(coordinatorWord({ ...ENROLLED, routeCurrent: false })).toBe("route changed");
    expect(coordinatorLine({ state: "unreadable" })).toMatch(/cannot be read/);
    expect(coordinatorLine({ ...ENROLLED, routeCurrent: false })).toMatch(/address changed/);
    const { expiresAt: _, ...noExpiry } = ENROLLED;
    expect(coordinatorLine(noExpiry)).toMatch(/no recorded expiry/);
  });
});
