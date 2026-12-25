// @vitest-environment happy-dom
/** Config navigation uses the merged controls and exact validated bytes, with one Save and apply (#1363). */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { THEMES } from "@orrery/design";
import type { ConfigDocument, ConfigGetResult, ConfigSetParams, HookView, HooksTrustParams } from "@orrery/protocol";
import { featureWarning } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import type { FirstRunBridge, FirstRunStatus } from "../../src/first-run-contract.js";
import { FIRST_RUN_SAMPLE } from "../../src/first-run-sample.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { ConfigProvider } from "../src/config/config-context.js";
import { ConfigSurface } from "../src/config/config-surface.js";
import { PolicyPanel } from "../src/config/policy-editor.js";
import { agentSettingsUrl, resolveRoute } from "../src/route-table.js";
import { projectEdits } from "../src/config/structured-form/collection-model.js";
import { parse as parseYaml, stringify as stringifyYaml } from "yaml";
import { fakeBridge } from "./fake-bridge.js";
import { CONFIG_GET, CONFIG_TEXT } from "./fixtures-config.js";
import { AS_OF } from "./fixtures.js";
import { harness, stubMatchMedia } from "./harness.js";
import { expectedToken, installDesignSystem, installSurfaceStyles, resolved, setTheme } from "./themes.js";

const cleanupFns: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (cleanupFns.length) cleanupFns.pop()?.();
});
const meta = { acceptsAbsent: true, acceptsNull: false, visibility: "non-secret", default: { state: "none" } } as const;
it("withholds current config source after read authority is withdrawn while retaining private edits", async () => {
  const f = setup();
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "private-retained-command" } });
  act(() => f.fake.connect({ ...f.fake.connection, methods: [] }));
  await screen.findByText("Configuration source withheld");
  expect(screen.queryByDisplayValue("private-retained-command")).toBeNull();
  expect(screen.queryByLabelText("orrery.permissions.json")).toBeNull();
  act(() => f.fake.connect({ ...f.fake.connection, methods: ["config.get", "config.set", "config.apply"] }));
  await waitFor(() => expect(command().value).toBe("private-retained-command"));
  expect(f.writes).toHaveLength(0);
});
it("shows the judge's setup on the connected Config route, only from a daemon that lists judge.status (#701)", async () => {
  const f = setup();
  await screen.findByRole("group", { name: "Configuration" });
  expect(screen.queryByLabelText("Plain-language rule judge")).toBeNull();
  let reads = 0;
  f.fake.bridge.config.judgeStatus = async () => {
    reads++;
    return {
      ok: true,
      result: {
        active: false,
        enabled: false,
        config: { state: "none" },
        auth: "token",
        principal: "casey",
        grants: [],
        budget: { state: "uninitialized" },
      },
    };
  };
  act(() =>
    f.fake.connect({ ...f.fake.connection, methods: ["config.get", "config.set", "config.apply", "judge.status"] }),
  );
  const section = await screen.findByLabelText("Plain-language rule judge");
  await waitFor(() => expect(section.textContent).toContain("orrery judge budget init"));
  expect(reads).toBeGreaterThan(0);
  // Another daemon: what was shown goes, and is read again for that one.
  const before = reads;
  act(() => f.changeTarget());
  await waitFor(() => expect(reads).toBeGreaterThan(before));
});
it("lands orrery://config/agents/<id> on that agent's command in the mounted form (#1369)", async () => {
  const route = resolveRoute(agentSettingsUrl("codex"));
  if (route?.kind !== "agent-settings") throw new Error("Expected the agent-settings route.");
  const f = setup({ agentEntry: route });
  await screen.findByRole("group", { name: "Configuration" });
  const second = screen.getByLabelText<HTMLInputElement>(/^Commandagents\[1\]\.command/);
  expect(second.value).toBe("codex-acp");
  await waitFor(() => expect(document.activeElement).toBe(second));
  expect(screen.getByLabelText<HTMLInputElement>(/^Commandagents\[0\]\.command/)).not.toBe(document.activeElement);
  for (let open = second.closest("details"); open; open = open.parentElement?.closest("details") ?? null)
    expect(open.open).toBe(true);
  expect(f.writes).toHaveLength(0);
});
it("shows Remote daemons on the connected Config route, only from a daemon that lists remotes.list (#1206)", async () => {
  const f = setup();
  await screen.findByRole("group", { name: "Configuration" });
  expect(screen.queryByRole("region", { name: "Remote daemons" })).toBeNull();
  (f.fake.bridge as { remotes?: unknown }).remotes = {
    list: async () => ({ ok: true, result: { remotes: [], canIssue: true } }),
    enroll: async () => ({ ok: false, error: { code: "NOT_SUPPORTED", message: "unused" } }),
  };
  act(() =>
    f.fake.connect({
      ...f.fake.connection,
      methods: ["config.get", "config.set", "config.apply", "remotes.list", "remotes.enroll"],
    }),
  );
  const section = await screen.findByRole("region", { name: "Remote daemons" });
  await waitFor(() => expect(section.textContent).toContain("No remotes are configured"));
});
function setup({
  metadata = true,
  writable = true,
  deferIdentity = false,
  width = 1280,
  variant = false,
  firstRun,
  applyOutcome = "applied",
  source = "bundled",
  open,
  unreadable = false,
  policy = false,
  agentEntry,
  candidate,
  saved,
}: {
  metadata?: boolean;
  writable?: boolean;
  deferIdentity?: boolean;
  width?: number;
  variant?: boolean;
  firstRun?: FirstRunBridge;
  /** `lost`: the daemon never answers the apply, as when the connection drops (#1363). */
  applyOutcome?: "applied" | "restart-required" | "invalid" | "lost";
  source?: DaemonTargetSnapshot["source"];
  open?: ConfigDocument;
  /** No configuration to read: no workspace has been set up. */
  unreadable?: boolean;
  /** Also mount the Agents permissions panel for `claude`, over the same drafts (#1365). */
  policy?: boolean;
  /** Open on `orrery://config/agents/<id>` (#1369): two agents, with an id field per entry. */
  agentEntry?: { agentId: string };
  /** What the daemon parses a reviewed candidate to. */
  candidate?: Record<string, unknown>;
  /** The configuration file the daemon reports, in place of the usual one (#2596). */
  saved?: { path: string; parsed: Record<string, unknown> };
} = {}) {
  stubMatchMedia(width);
  const fake = fakeBridge();
  const bridge: OrreryBridge = fake.bridge;
  if (firstRun) Object.assign(bridge, { firstRun });
  let target: DaemonTargetSnapshot = {
    epoch: 1,
    url: "http://localhost:7331",
    source,
    environmentOverride: false,
    ...(!deferIdentity ? { identity: { workspaceId: "workspace", instanceId: "daemon" } } : {}),
  };
  const targets = new Set<(value: DaemonTargetSnapshot) => void>();
  bridge.daemonConnection = {
    read: () => target,
    subscribe: (fn) => {
      targets.add(fn);
      return () => targets.delete(fn);
    },
    show: () => {},
    onShow: () => () => {},
    connect: async () => ({ ok: true }),
    cancel: () => {},
    activate: () => {},
  };
  const schema: NonNullable<ConfigGetResult["formSchema"]> = {
    version: 1,
    root: {
      ...meta,
      kind: "object",
      acceptsAbsent: false,
      fields: {
        agents: {
          ...meta,
          kind: "array",
          item: {
            ...meta,
            kind: "object",
            fields: {
              ...(agentEntry
                ? { id: { ...meta, kind: "scalar", field: { path: "agents[].id", type: "string", required: true } } }
                : {}),
              command: { ...meta, kind: "scalar", field: { path: "agents[].command", type: "string", required: true } },
              env: {
                ...meta,
                visibility: "withheld",
                kind: "record",
                value: { ...meta, kind: "scalar", field: { path: "agents[].env", type: "string", required: false } },
              },
            },
          },
        },
      },
    },
  };
  if (variant && schema.root.kind === "object") {
    const agent = schema.root.fields.agents;
    if (agent?.kind !== "array") throw new Error("Expected agent array fixture.");
    const local = agent.item;
    if (local.kind !== "object") throw new Error("Expected local agent fixture.");
    agent.item = {
      ...meta,
      kind: "union",
      discriminator: "type",
      branches: {
        local,
        ssh: {
          ...meta,
          kind: "object",
          fields: {
            env: local.fields.env!,
            hostname: { ...meta, kind: "scalar", field: { path: "agents[].hostname", type: "string", required: true } },
          },
        },
      },
    };
  }
  let data: ConfigGetResult = {
    ...structuredClone(CONFIG_GET),
    ...(metadata ? { formSchema: schema } : {}),
    generation: {
      savedRevision: CONFIG_GET.config.revision,
      activeRevision: CONFIG_GET.config.revision,
      activeGeneration: "generation-1",
      state: "active",
      restartRequired: [],
    },
  };
  data.config.parsed = {
    agents: [
      {
        ...(variant ? { type: "local", extension: { nested: [false, 0, ""] } } : {}),
        id: "claude",
        command: "claude-code",
        roles: ["developer"],
        env: { TOKEN: "private-form-secret" },
        ...(policy
          ? {
              permissions: {
                default: "ask",
                rules: [{ match: { kind: "execute", command: "git push" }, decision: "deny" }],
              },
            }
          : {}),
      },
      ...(agentEntry ? [{ id: "codex", command: "codex-acp", roles: ["review"] }] : []),
    ],
  };
  if (saved) data.config = { ...data.config, ...structuredClone(saved) };
  const writes: ConfigSetParams[] = [];
  let applyCount = 0;
  fake.connect({
    ...fake.connection,
    methods: writable ? ["config.get", "config.set", "config.apply"] : ["config.get"],
  });
  fake.script({
    "config.get": () =>
      unreadable
        ? { ok: false, error: { code: "AGENT_TRANSPORT", message: "No configuration." } }
        : { ok: true, result: structuredClone(data) },
    "config.set": (params) => {
      writes.push(params);
      const last = params.edits?.at(-1);
      const text =
        params.text ??
        CONFIG_TEXT.replace(
          "command: claude-code",
          `command: ${String(last?.kind === "set" ? last.value : "claude-code")}`,
        );
      /* With the permissions panel mounted, the daemon's answer is the draft itself, so a test can
         read back exactly what a save would write (#1365). */
      const drafted = policy
        ? params.edits
          ? projectEdits(data.config.parsed, params.edits)
          : parseYaml(params.text ?? "")
        : undefined;
      const document = {
        ...data.config,
        revision: "reviewed-revision",
        text: drafted === undefined ? text : stringifyYaml(drafted),
        parsed:
          drafted ??
          structuredClone(candidate ?? { agents: [{ id: "claude", command: "new-command", roles: ["developer"] }] }),
      };
      if (params.validateOnly)
        return { ok: true, result: { document, written: false, validation: { errors: [] }, asOf: AS_OF } };
      data = {
        ...data,
        config: document,
        generation: { ...data.generation!, savedRevision: document.revision, state: "pending" },
      };
      return { ok: true, result: { document, written: true, generation: data.generation!, asOf: AS_OF } };
    },
  });
  let lose = applyOutcome === "lost";
  bridge.config.apply = async (params) => {
    applyCount++;
    expect(params).toEqual({ expectedRevision: "reviewed-revision", expectedGeneration: "generation-1" });
    if (lose) {
      lose = false;
      return { ok: false, error: { code: "AGENT_TRANSPORT", message: "No answer." } };
    }
    if (applyOutcome !== "applied" && applyOutcome !== "lost") {
      data = {
        ...data,
        generation: {
          ...data.generation!,
          state: applyOutcome,
          restartRequired: applyOutcome === "restart-required" ? ["agents"] : [],
        },
      };
      return {
        ok: true,
        result: {
          outcome: applyOutcome,
          status: data.generation!,
          validation: { errors: applyOutcome === "invalid" ? [{ path: "agents", message: "refused" }] : [] },
        },
      };
    }
    data = {
      ...data,
      generation: {
        ...data.generation!,
        activeRevision: "reviewed-revision",
        activeGeneration: "generation-2",
        state: "active",
      },
    };
    return { ok: true, result: { outcome: "applied", status: data.generation!, validation: { errors: [] } } };
  };
  cleanupFns.push(fake.install());
  const h = harness("darwin", bridge.preferences);
  cleanupFns.push(h.dispose);
  /* The app's route, as App.tsx hands it to Settings: a config document. Launch work is on Runs since #1366. */
  let route!: (next: { open?: ConfigDocument }) => void;
  const opened: string[] = [];
  function Navigation() {
    const [config, setConfig] = useState(true);
    const [current, setCurrent] = useState<{ open?: ConfigDocument }>(open ? { open } : {});
    route = (next) => act(() => setCurrent(next));
    return (
      <>
        <button onClick={() => setConfig((v) => !v)}>{config ? "Go to Runs" : "Back to Config"}</button>
        {config ? (
          <ConfigSurface
            connection="live"
            onOpen={(url) => opened.push(url)}
            {...(current.open ? { open: current.open, openRequest: current } : {})}
            {...(agentEntry ? { agentEntry } : {})}
          />
        ) : (
          <p>Runs surface</p>
        )}
        {policy && <PolicyPanel agentId="claude" live onClose={() => {}} onOpen={(url) => opened.push(url)} />}
      </>
    );
  }
  render(
    <h.Providers>
      <ConfigProvider>
        <Navigation />
      </ConfigProvider>
    </h.Providers>,
  );
  return {
    fake,
    writes,
    opened,
    route: (next: { open?: ConfigDocument }) => route(next),
    changeTarget: () => {
      target = {
        ...target,
        epoch: target.epoch + 1,
        identity: { workspaceId: "other-workspace", instanceId: "other-daemon" },
      };
      for (const listener of targets) listener(target);
    },
    applies: () => applyCount,
    /** Another source (a second window, a hand edit) saves a revision the daemon has not applied. */
    saveElsewhere: () => {
      data = {
        ...data,
        config: { ...data.config, revision: "elsewhere-revision" },
        generation: { ...data.generation!, savedRevision: "elsewhere-revision", state: "pending" },
      };
    },
    resolveIdentity: () => {
      target = { ...target, identity: { workspaceId: "workspace", instanceId: "daemon" } };
      for (const listener of targets) listener(target);
    },
  };
}
const command = () => screen.getByLabelText<HTMLInputElement>(/^Commandagents\[0\]\.command/);

describe.each(THEMES)("wired configuration route in %s", (theme) => {
  it("keeps a pending variant review across unrelated Studio rerenders", async () => {
    const f = setup({ variant: true });
    setTheme(theme);
    await screen.findByRole("group", { name: "Configuration" });
    fireEvent.change(command(), { target: { value: "draft-command" } });
    fireEvent.click(screen.getByRole("button", { name: "Agents entry variant" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "ssh" }));
    expect(screen.getByRole("button", { name: "Confirm variant change" })).toBeTruthy();
    expect(f.writes).toHaveLength(0);
    // Same live connection: the provider rerenders and Studio.value recursively copies the draft.
    act(() => f.fake.connect({ ...f.fake.connection }));
    expect(screen.getByRole("button", { name: "Confirm variant change" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Confirm variant change" }));
    expect(screen.queryByLabelText(/^Commandagents/)).toBeNull();
    expect(screen.getByLabelText<HTMLInputElement>(/^hostnameagents/).value).toBe("");
    expect(f.writes).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
    await waitFor(() => expect(f.writes.length).toBeGreaterThan(0));
    expect(f.writes[0]?.edits).toEqual([
      { kind: "set", path: ["agents", 0, "command"], value: "draft-command" },
      { kind: "remove", path: ["agents", 0, "command"] },
      { kind: "set", path: ["agents", 0, "type"], value: "ssh" },
    ]);
    expect(f.writes.every((write) => write.validateOnly)).toBe(true);
  });
  it("stacks narrow fields and wraps complete action labels", async () => {
    installDesignSystem();
    installSurfaceStyles();
    setup({ width: 600 });
    setTheme(theme);
    await screen.findByRole("group", { name: "Configuration" });
    expect(command().closest("[data-config-layout]")?.getAttribute("data-config-layout")).toBe("stacked");
    expect(resolved(command().closest(".orrery-field")!, "grid-template-columns")).toBe("minmax(0, 1fr)");
    const action = screen.getByRole("button", { name: "Read current configuration" });
    expect(resolved(action, "white-space")).toBe("normal");
    expect(resolved(action, "overflow-wrap")).toBe("anywhere");
  });
  it("reviews then saves the daemon's bytes and offers explicit activation", async () => {
    installDesignSystem();
    setup();
    setTheme(theme);
    await screen.findByRole("group", { name: "Configuration" });
    expect(command().closest("[data-config-layout]")?.getAttribute("data-config-layout")).toBe("columns");
    expect(resolved(command(), "border-top-color")).toBe(expectedToken(theme, "border-control"));
    expect(document.body.textContent).not.toContain("private-form-secret");
    fireEvent.change(command(), { target: { value: "new-command" } });
    const save = screen.getByRole("button", { name: "Save and apply" });
    expect(save.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(save);
    fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
    await screen.findByText("Review configuration changes");
    expect(screen.queryByLabelText("Reviewed configuration candidate")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Review private YAML" }));
    expect(screen.getByLabelText<HTMLTextAreaElement>("Reviewed configuration candidate").value).toContain(
      "# The agent that does the work",
    );
    // One press saves the reviewed bytes and applies exactly that revision (#1363).
    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
    await screen.findByText(/^Saved and applied\./);
    expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull();
    // Revision and generation ids are folded under Details.
    expect(screen.queryByText(/Saved revision:/)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    // The status line follows the apply's reread, which can land a render after the outcome.
    expect(await screen.findByText(/Saved configuration: active/)).toBeTruthy();
    expect(screen.getByText("Active generation: generation-2")).toBeTruthy();
  });
});
it("shows the warning of an experimental flag a change turns on and saves only once it is accepted (#1132)", async () => {
  const f = setup({
    candidate: {
      agents: [{ id: "claude", driver: "claude-agent-sdk", roles: ["developer"] }],
      experimental: { "claude-agent-sdk": true },
    },
  });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const warning = screen.getByRole("group", { name: "Experimental features this change turns on" });
  expect(warning.textContent).toContain(
    "claude-agent-sdk is experimental. The Claude Agent SDK integration is not officially approved by Anthropic. Use it at your own risk.",
  );
  const save = screen.getByRole("button", { name: "Save and apply" });
  expect(save.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(save);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
  fireEvent.click(screen.getByRole("checkbox", { name: "I understand, and turn it on at my own risk" }));
  expect(save.getAttribute("aria-disabled")).not.toBe("true");
  fireEvent.click(save);
  await screen.findByText(/^Saved and applied\./);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1);
});
it("shows agent-ui's own warning before a change that opts in is saved, and saves only once accepted (#1978)", async () => {
  const f = setup({ candidate: { experimental: { "agent-ui": true } } });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const warning = screen.getByRole("group", { name: "Experimental features this change turns on" });
  expect(warning.textContent).toContain(`agent-ui is experimental. ${featureWarning("agent-ui")}`);
  expect(warning.textContent).toContain("A view shows only what you may read yourself");
  const save = screen.getByRole("button", { name: "Save and apply" });
  expect(save.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(save);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
  fireEvent.click(screen.getByRole("checkbox", { name: "I understand, and turn it on at my own risk" }));
  expect(save.getAttribute("aria-disabled")).not.toBe("true");
  fireEvent.click(save);
  await screen.findByText(/^Saved and applied\./);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1);
});
it("shows project memory's own warning before a change that opts in is saved, and saves only once accepted (#1814)", async () => {
  const f = setup({ candidate: { experimental: { "project-memory": true } } });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const warning = screen.getByRole("group", { name: "Experimental features this change turns on" });
  expect(warning.textContent).toContain(`project-memory is experimental. ${featureWarning("project-memory")}`);
  expect(warning.textContent).toContain("the agent's model provider sees that brief");
  const save = screen.getByRole("button", { name: "Save and apply" });
  expect(save.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(save);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
  fireEvent.click(screen.getByRole("checkbox", { name: "I understand, and turn it on at my own risk" }));
  expect(save.getAttribute("aria-disabled")).not.toBe("true");
  fireEvent.click(save);
  await screen.findByText(/^Saved and applied\./);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1);
});
it("shows the hooks warning before a change that opts in is saved, and saves only once accepted (#1950)", async () => {
  const f = setup({ candidate: { experimental: { hooks: true } } });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const warning = screen.getByRole("group", { name: "Experimental features this change turns on" });
  expect(warning.textContent).toContain(`hooks is experimental. ${featureWarning("hooks")}`);
  expect(warning.textContent).toContain("outside any agent sandbox");
  const save = screen.getByRole("button", { name: "Save and apply" });
  expect(save.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(save);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
  fireEvent.click(screen.getByRole("checkbox", { name: "I understand, and turn it on at my own risk" }));
  expect(save.getAttribute("aria-disabled")).not.toBe("true");
  fireEvent.click(save);
  await screen.findByText(/^Saved and applied\./);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1);
});
describe("hooks a save adds or changes (#1946)", () => {
  const digest = (c: string) => `sha256:${c.repeat(64)}`;
  const guard = { id: "guard", event: "tool.pre", command: { program: "/opt/private-program.sh" } };
  const candidate = {
    agents: [{ id: "claude", command: "new-command", roles: ["developer"] }],
    version: 3,
    hooks: { list: [guard] },
  };
  const HOOK_METHODS = ["hooks.list", "hooks.get", "hooks.trust", "hooks.revoke"];

  function withHooks(options: Parameters<typeof setup>[0], methods = HOOK_METHODS) {
    const f = setup({ candidate, ...options });
    let trusted = false;
    const view = (hookId: string, state: HookView["trust"]): HookView => ({
      hookRef: `daemon/${hookId}`,
      hookId,
      scope: "daemon",
      source: "daemon",
      events: ["tool.pre"],
      handler: "command",
      enabled: true,
      counted: true,
      trust: state,
    });
    const trust = vi.fn((params: HooksTrustParams) => {
      if (!params.reviewed)
        return {
          ok: true as const,
          result: {
            trusted: false as const,
            review: {
              hookRef: params.hookRef,
              definitionDigest: digest("a"),
              programPath: "/opt/private-program.sh",
              programDigest: digest("b"),
            },
            asOf: AS_OF,
          },
        };
      trusted = true;
      return {
        ok: true as const,
        result: {
          trusted: true as const,
          hookRef: params.hookRef,
          trustHash: digest("c"),
          trustedAt: AS_OF,
          asOf: AS_OF,
        },
      };
    });
    f.fake.script({
      "hooks.list": () => ({
        ok: true,
        result: {
          // The saved hook is listed only once the daemon runs the configuration that declares it.
          hooks: [
            ...(f.applies() > 0
              ? [view("guard", trusted ? { state: "trusted" } : { state: "untrusted", reason: "untrusted" })]
              : []),
            view("older", { state: "untrusted", reason: "untrusted" }),
          ],
          asOf: AS_OF,
        },
      }),
      "hooks.trust": trust,
    });
    act(() =>
      f.fake.connect({
        ...f.fake.connection,
        methods: ["config.get", "config.set", "config.apply", ...methods],
        versions: { app: "2.134", daemon: "2.134" },
      }),
    );
    return { ...f, trust };
  }
  async function review() {
    await screen.findByRole("group", { name: "Configuration" });
    fireEvent.change(command(), { target: { value: "new-command" } });
    fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
    return screen.findByRole("group", { name: "Hooks this change adds or changes" });
  }

  it("lists them before the save, trusts nothing by saving, then trusts exactly what is reviewed", async () => {
    const f = withHooks({});
    const before = await review();
    expect(before.textContent).toContain("guard");
    expect(before.textContent).toContain("new");
    expect(before.textContent).toContain("Saving does not trust them, and nothing changes until this is applied.");
    // A definition's values stay behind Review private YAML.
    expect(before.textContent).not.toContain("private-program");
    expect(screen.queryByRole("region", { name: "Hooks you saved" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
    const saved = await screen.findByRole("region", { name: "Hooks you saved" });
    const row = await waitFor(() => {
      const found = saved.querySelector<HTMLElement>('[data-hook-ref="daemon/guard"]');
      expect(found).not.toBeNull();
      return found!;
    });
    expect(row.dataset.trust).toBe("untrusted");
    // Only the hook this save changed; one that waited already is pointed to, not listed.
    expect(saved.querySelectorAll("[data-hook-row]")).toHaveLength(1);
    expect(saved.textContent).toMatch(/1.other hook not trusted yet\. Review it under Hooks, below\./);
    expect(f.trust).not.toHaveBeenCalled();

    fireEvent.click(within(row).getByRole("button", { name: "Review trust for guard" }));
    const shown = await within(row).findByRole("group", { name: "Review trust for guard" });
    expect(shown.textContent).toContain("/opt/private-program.sh");
    expect(shown.textContent).toContain(digest("b"));
    fireEvent.click(within(shown).getByRole("button", { name: "Trust exactly this for guard" }));
    await waitFor(() => expect(row.dataset.trust).toBe("trusted"));
    expect(f.trust.mock.calls.map(([params]) => params.reviewed)).toEqual([
      undefined,
      { definitionDigest: digest("a"), programDigest: digest("b") },
    ]);

    const dismiss = within(saved).getByRole("button", { name: "Dismiss" });
    dismiss.focus();
    fireEvent.click(dismiss);
    expect(screen.queryByRole("region", { name: "Hooks you saved" })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("region", { name: "Configuration review and activation" }));
  });

  it("offers no trust to a caller without hooks.trust, and says who can", async () => {
    withHooks({}, ["hooks.list"]);
    await review();
    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
    const saved = await screen.findByRole("region", { name: "Hooks you saved" });
    await waitFor(() => expect(saved.querySelector('[data-hook-ref="daemon/guard"]')).not.toBeNull());
    expect(within(saved).queryByRole("button", { name: /trust/i })).toBeNull();
    expect(saved.textContent).toContain("needs the hooks.trust permission");
  });

  it("does not list them as live while the saved configuration waits for a restart", async () => {
    withHooks({ applyOutcome: "restart-required" });
    await review();
    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
    await screen.findByText(/1.hook added or changed, and not trusted by saving\./);
    expect(screen.queryByRole("region", { name: "Hooks you saved" })).toBeNull();
  });
});
it("shows peer collaboration's own warning before a change that opts in is saved, and saves only once accepted (#1853)", async () => {
  const f = setup({ candidate: { experimental: { "peer-collaboration": true } } });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const warning = screen.getByRole("group", { name: "Experimental features this change turns on" });
  expect(warning.textContent).toContain(`peer-collaboration is experimental. ${featureWarning("peer-collaboration")}`);
  expect(warning.textContent).toContain("A peer message is another agent's words");
  const save = screen.getByRole("button", { name: "Save and apply" });
  expect(save.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(save);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
  fireEvent.click(screen.getByRole("checkbox", { name: "I understand, and turn it on at my own risk" }));
  expect(save.getAttribute("aria-disabled")).not.toBe("true");
  fireEvent.click(save);
  await screen.findByText(/^Saved and applied\./);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1);
});
it("shows both warnings when a change turns on peer collaboration and its stdio shim together (#1853, #1855)", async () => {
  setup({ candidate: { experimental: { "peer-collaboration": true, "peer-stdio-shim": true } } });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const warning = screen.getByRole("group", { name: "Experimental features this change turns on" });
  expect(warning.textContent).toContain(`peer-collaboration is experimental. ${featureWarning("peer-collaboration")}`);
  expect(warning.textContent).toContain(`peer-stdio-shim is experimental. ${featureWarning("peer-stdio-shim")}`);
  expect(screen.getByRole("button", { name: "Save and apply" }).getAttribute("aria-disabled")).toBe("true");
});
it("shows the daemon dashboard's warning before a change that opts in is saved, and saves only once accepted (#2020)", async () => {
  const f = setup({ candidate: { experimental: { "daemon-dashboard": true } } });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const warning = screen.getByRole("group", { name: "Experimental features this change turns on" });
  expect(warning.textContent).toContain(`daemon-dashboard is experimental. ${featureWarning("daemon-dashboard")}`);
  expect(warning.textContent).toContain("cannot detect a plain TCP forward");
  const save = screen.getByRole("button", { name: "Save and apply" });
  expect(save.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(save);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
  fireEvent.click(screen.getByRole("checkbox", { name: "I understand, and turn it on at my own risk" }));
  expect(save.getAttribute("aria-disabled")).not.toBe("true");
  fireEvent.click(save);
  await screen.findByText(/^Saved and applied\./);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1);
});
it("binds an accepted warning to the exact review: a new review of the same draft needs a fresh choice", async () => {
  const f = setup({
    candidate: {
      agents: [{ id: "claude", driver: "claude-agent-sdk", roles: ["developer"] }],
      experimental: { "claude-agent-sdk": true },
    },
  });
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  const accept = () =>
    screen.getByRole<HTMLInputElement>("checkbox", { name: "I understand, and turn it on at my own risk" });
  fireEvent.click(accept());
  expect(accept().checked).toBe(true);
  const reviews = f.writes.length;
  // The same draft sequence, reviewed again: the daemon answers with a new review.
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await waitFor(() => expect(f.writes.length).toBeGreaterThan(reviews));
  await screen.findByText("Review configuration changes");
  await waitFor(() => expect(accept().checked).toBe(false));
  const save = screen.getByRole("button", { name: "Save and apply" });
  expect(save.getAttribute("aria-disabled")).toBe("true");
  // The keyboard path is refused the same way.
  fireEvent.keyDown(window, { key: "s", ctrlKey: true, metaKey: true });
  fireEvent.click(save);
  expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
});
it("asks for no acceptance when the change turns on no warned flag", async () => {
  setup();
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "new-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await screen.findByText("Review configuration changes");
  expect(screen.queryByRole("group", { name: "Experimental features this change turns on" })).toBeNull();
});
it("keeps the draft across surface navigation and asks before replacing it with Raw", async () => {
  const f = setup();
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "retained-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Go to Runs" }));
  expect(screen.queryByRole("group", { name: "Configuration" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Back to Config" }));
  expect(command().value).toBe("retained-command");
  expect(f.fake.calls.filter((c) => c.method === "config.get")).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "Edit YAML" }));
  expect(screen.getByRole("region", { name: "Replace configuration draft" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  expect(command().value).toBe("retained-command");
  fireEvent.click(screen.getByRole("button", { name: "Edit YAML" }));
  fireEvent.click(screen.getByRole("button", { name: "Discard draft and switch" }));
  expect(screen.getByLabelText<HTMLTextAreaElement>("orrery.config.yaml").value).toBe(CONFIG_TEXT);
  expect(f.writes).toHaveLength(0);
});
it("shows structured metadata absence honestly and keeps raw writes authority-gated", async () => {
  const f = setup({ metadata: false, writable: false });
  await screen.findByText("Structured metadata unavailable");
  fireEvent.click(screen.getByRole("button", { name: "Edit YAML" }));
  expect(screen.getByLabelText<HTMLTextAreaElement>("orrery.config.yaml").readOnly).toBe(true);
  expect(f.writes).toHaveLength(0);
});
it("keeps the independent permission sidecar current without replacing a config draft", async () => {
  const f = setup();
  await screen.findByRole("group", { name: "Configuration" });
  fireEvent.change(command(), { target: { value: "retained-command" } });
  fireEvent.click(screen.getByRole("button", { name: "Show orrery.permissions.json" }));
  f.fake.script({
    "config.get": () => ({
      ok: true,
      result: {
        ...CONFIG_GET,
        permissions: { ...CONFIG_GET.permissions, revision: "sidecar-new", text: "new sidecar bytes" },
      },
    }),
  });
  act(() =>
    f.fake.notify({
      kind: "notification",
      method: "config.changed",
      params: {
        subscriptionId: "sub-1",
        document: "permissions",
        revision: "sidecar-new",
        path: CONFIG_GET.permissions.path,
        at: AS_OF,
      },
    }),
  );
  await waitFor(() =>
    expect(screen.getByLabelText<HTMLTextAreaElement>("orrery.permissions.json").value).toBe("new sidecar bytes"),
  );
  expect(command().value).toBe("retained-command");
  expect(f.writes).toHaveLength(0);
});
it("rereads when the initial authoritative identity arrives, instead of mounting unbound values", async () => {
  const f = setup({ deferIdentity: true });
  await screen.findByText("Waiting for an authoritative daemon target");
  f.resolveIdentity();
  await screen.findByRole("group", { name: "Configuration" });
  await waitFor(() => expect(f.fake.calls.filter((c) => c.method === "config.get")).toHaveLength(2));
});

it.each(["navigation", "target", "read authority"])(
  "does not carry a pending variant confirmation across %s changes",
  async (change) => {
    const f = setup({ variant: true });
    await screen.findByRole("group", { name: "Configuration" });
    fireEvent.change(command(), { target: { value: "retained-command" } });
    fireEvent.click(screen.getByRole("button", { name: "Agents entry variant" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "ssh" }));
    const confirm = screen.getByRole("button", { name: "Confirm variant change" });
    if (change === "navigation") {
      fireEvent.click(screen.getByRole("button", { name: "Go to Runs" }));
      fireEvent.click(screen.getByRole("button", { name: "Back to Config" }));
      expect(command().value).toBe("retained-command");
    } else if (change === "target") {
      act(() => f.changeTarget());
      await screen.findByText("Configuration source withheld");
    } else {
      act(() => f.fake.connect({ ...f.fake.connection, methods: [] }));
      await screen.findByText("Configuration source withheld");
      act(() => f.fake.connect({ ...f.fake.connection, methods: ["config.get", "config.set", "config.apply"] }));
      await waitFor(() => expect(command().value).toBe("retained-command"));
    }
    expect(screen.queryByRole("button", { name: "Confirm variant change" })).toBeNull();
    fireEvent.click(confirm);
    expect(f.writes).toHaveLength(0);
  },
);

describe("keeping the first-run workspace reopenable after a save (#1192)", () => {
  const unbound: FirstRunStatus = {
    state: "selection-required",
    reason: "The workspace's configuration was saved without being bound for reopening.",
    changedConfiguration: { workspace: "/workspace" },
  };
  function setupBridge(bind: () => ReturnType<NonNullable<FirstRunBridge["bindConfiguration"]>>, status = unbound) {
    return {
      status: vi.fn<FirstRunBridge["status"]>(async () => ({ ok: true, result: status })),
      choose: vi.fn<FirstRunBridge["choose"]>(),
      prepare: vi.fn<FirstRunBridge["prepare"]>(),
      connect: vi.fn<FirstRunBridge["connect"]>(),
      reviewConfiguration: vi.fn<NonNullable<FirstRunBridge["reviewConfiguration"]>>(async () => ({
        ok: true,
        result: {
          state: "configuration-review",
          review: { id: "review-1", revision: "reviewed-revision", agentCount: 1, checks: [] },
        },
      })),
      cancelConfigurationReview: vi.fn<NonNullable<FirstRunBridge["cancelConfigurationReview"]>>(),
      bindConfiguration: vi.fn<NonNullable<FirstRunBridge["bindConfiguration"]>>(bind),
    } satisfies FirstRunBridge;
  }
  const prepared: FirstRunStatus = {
    state: "prepared",
    project: "/project",
    workspace: "/workspace",
    sample: FIRST_RUN_SAMPLE,
  };
  async function saveThenApplyAtOnce() {
    await screen.findByRole("group", { name: "Configuration" });
    fireEvent.change(command(), { target: { value: "new-command" } });
    fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
    await screen.findByText("Review configuration changes");
    // Save and apply: the apply half starts at once, and waits for the save's bind itself.
    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
  }

  it("holds Apply until a slow bind settles, then binds exactly the saved revision", async () => {
    let finish!: () => void;
    const firstRun = setupBridge(
      () =>
        new Promise((resolve) => {
          finish = () => resolve({ ok: true, result: prepared });
        }),
    );
    const f = setup({ firstRun });
    await saveThenApplyAtOnce();
    await waitFor(() => expect(firstRun.bindConfiguration).toHaveBeenCalledWith("review-1"));
    expect(document.querySelector('[data-reopen-binding="binding"]')).not.toBeNull();
    expect(f.applies()).toBe(0);
    expect(screen.queryByText(/^Saved and applied/)).toBeNull();
    await act(async () => finish());
    await screen.findByText(/^Saved and applied\./);
    expect(f.applies()).toBe(1);
    expect(document.querySelector('[data-reopen-binding="bound"]')).not.toBeNull();
  });

  it("says a refused bind before any restart guidance, and still applies to the live daemon", async () => {
    const firstRun = setupBridge(async () => ({
      ok: false,
      error: { code: "FIRST_RUN_REFUSED", message: "The selected local workspace is no longer live." },
    }));
    const f = setup({ firstRun });
    await saveThenApplyAtOnce();
    await screen.findByText(/^Saved and applied\..* The saved configuration is not bound for reopening/);
    expect(f.applies()).toBe(1);
    const notice = document.querySelector('[data-reopen-binding="refused"]');
    expect(notice?.textContent).toContain("The selected local workspace is no longer live.");
    expect(notice?.textContent).toContain("Before quitting");
  });

  it("treats an unanswered setup status as unknown, not as nothing to bind", async () => {
    const firstRun = setupBridge(async () => ({ ok: true, result: prepared }));
    firstRun.status.mockResolvedValue({ ok: false, error: { code: "UNAVAILABLE", message: "Setup is busy." } });
    const f = setup({ firstRun });
    await saveThenApplyAtOnce();
    await screen.findByText(/not bound for reopening, so a restart will not open this workspace/);
    expect(f.applies()).toBe(1);
    expect(firstRun.bindConfiguration).not.toHaveBeenCalled();
    expect(document.querySelector('[data-reopen-binding="refused"]')?.textContent).toContain("Setup is busy.");
  });

  it("shows nothing and binds nothing for a workspace that is already bound", async () => {
    const firstRun = setupBridge(async () => ({ ok: true, result: prepared }), prepared);
    const f = setup({ firstRun });
    await saveThenApplyAtOnce();
    await screen.findByText(/^Saved and applied\./);
    expect(f.applies()).toBe(1);
    expect(firstRun.reviewConfiguration).not.toHaveBeenCalled();
    expect(document.querySelector("[data-reopen-binding]")).toBeNull();
  });

  describe("a change the app could not reopen with (#2596)", () => {
    const base = {
      agents: [{ id: "claude", command: "claude-code", roles: ["developer"] }],
      workspace: { provider: "local", root: "/project", hostId: "local" },
      workflows: ["first-run/workflow.yaml", "workflows"],
    };
    const warning = "This change stops the app from reopening this workspace";
    /** The daemon reports the workspace's own file, with `parsed` in it. */
    function workspaceSetup(candidate: Record<string, unknown>, parsed: Record<string, unknown> = base) {
      const firstRun = setupBridge(async () => ({ ok: true, result: prepared }), prepared);
      return Object.assign(setup({ firstRun, candidate, saved: { path: "/workspace/orrery.config.yaml", parsed } }), {
        firstRun,
      });
    }
    async function review() {
      await screen.findByRole("group", { name: "Configuration" });
      fireEvent.change(command(), { target: { value: "new-command" } });
      fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
      await screen.findByText("Review configuration changes");
    }
    const save = () => screen.getByRole<HTMLButtonElement>("button", { name: "Save and apply" });

    it("says so before saving, and saves only once the person accepts it", async () => {
      const f = workspaceSetup({ ...base, workspace: { ...base.workspace, root: "/elsewhere" } });
      await review();
      const group = await screen.findByRole("group", { name: warning });
      expect(group.textContent).toContain("The workspace folder has to stay the project chosen in setup.");
      fireEvent.click(save());
      fireEvent.keyDown(document.body, { key: "s", ctrlKey: true });
      await act(async () => {});
      expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
      fireEvent.click(screen.getByRole("checkbox", { name: "I understand, and save it anyway" }));
      fireEvent.click(save());
      await waitFor(() => expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1));
    });

    it("offers Save only once it is known whether the app can reopen", async () => {
      const f = workspaceSetup({ ...base, plugins: ["some-plugin"] });
      let answer!: () => void;
      f.firstRun.status.mockImplementationOnce(
        () => new Promise((resolve) => (answer = () => resolve({ ok: true, result: prepared }))),
      );
      await review();
      expect(save().getAttribute("aria-disabled") ?? String(save().disabled)).toBe("true");
      fireEvent.keyDown(document.body, { key: "s", ctrlKey: true });
      await act(async () => answer());
      await screen.findByRole("group", { name: warning });
      expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
    });

    it("says nothing about a change that keeps the workspace reopenable", async () => {
      const f = workspaceSetup({ ...base, agents: [{ ...base.agents[0], command: "new-command" }] });
      await review();
      await act(async () => {});
      expect(screen.queryByRole("group", { name: warning })).toBeNull();
      fireEvent.click(save());
      await waitFor(() => expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1));
    });

    it("does not hold back an edit to a configuration that already could not be reopened", async () => {
      const plugins = { ...base, plugins: ["some-plugin"] };
      workspaceSetup({ ...plugins, agents: [] }, plugins);
      await review();
      await act(async () => {});
      expect(screen.queryByRole("group", { name: warning })).toBeNull();
    });
  });
});

describe("one Save and apply (#1363)", () => {
  async function saveAndApply() {
    await screen.findByRole("group", { name: "Configuration" });
    fireEvent.change(command(), { target: { value: "new-command" } });
    fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
    await screen.findByText("Review configuration changes");
    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
  }

  it("ends with the change active, one confirmation and no second button", async () => {
    const f = setup();
    await saveAndApply();
    await screen.findByText(
      "Saved and applied. New launches use this configuration; runs already started keep theirs.",
    );
    expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1);
    expect(f.applies()).toBe(1);
    expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Save and apply" })).toBeNull();
  });

  it("names the step a restart-required change needs, for the app's own daemon and for orrery serve (#1358)", async () => {
    setup({ applyOutcome: "restart-required" });
    await saveAndApply();
    await screen.findByText("Applied. Quit and reopen the app to restart its daemon, and the change takes effect.");
    // Nothing is left to apply: the restart is the step, not another button.
    expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(await screen.findByText(/Saved configuration: waiting for a daemon restart/)).toBeTruthy();
    expect(document.body.textContent).not.toContain("restart-required");
    cleanup();
    setup({ applyOutcome: "restart-required", source: "saved" });
    await saveAndApply();
    await screen.findByText("Applied. Restart orrery serve where this daemon runs, and the change takes effect.");
    expect(document.body.textContent).not.toContain("restart-required");
  });

  it("says a refused apply left the change saved but not active, and how to go on", async () => {
    const f = setup({ applyOutcome: "invalid" });
    await saveAndApply();
    await screen.findByText(
      "Saved, but not active: the daemon refused the saved configuration as invalid. Fix the reported fields, then Save and apply again.",
    );
    expect(f.applies()).toBe(1);
    expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull();
  });

  it("offers Apply saved configuration after an unanswered apply, once current state is read", async () => {
    const f = setup({ applyOutcome: "lost" });
    await saveAndApply();
    await screen.findByText(/^Saved, but not active: the daemon did not confirm the apply\./);
    expect(f.applies()).toBe(1);
    fireEvent.click(screen.getByRole("button", { name: "Read current configuration" }));
    const apply = await screen.findByRole("button", { name: "Apply saved configuration" });
    await waitFor(() => expect(apply.getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(apply);
    await screen.findByText("Applied. New launches use the saved configuration.");
    expect(f.applies()).toBe(2);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull());
  });

  it("recovers only this window's own reviewed revision: the apply names exactly it", async () => {
    const f = setup({ applyOutcome: "lost" });
    await saveAndApply();
    await screen.findByText(/^Saved, but not active: the daemon did not confirm the apply\./);
    fireEvent.click(screen.getByRole("button", { name: "Read current configuration" }));
    const apply = await screen.findByRole("button", { name: "Apply saved configuration" });
    await waitFor(() => expect(apply.getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(apply);
    // The apply mock checks expectedRevision is "reviewed-revision", the bytes this window saved.
    await screen.findByText("Applied. New launches use the saved configuration.");
    expect(f.applies()).toBe(2);
  });

  it("offers no Apply for a pending revision another source saved, even after this window's own save", async () => {
    const f = setup({ applyOutcome: "lost" });
    await saveAndApply();
    await screen.findByText(/^Saved, but not active: the daemon did not confirm the apply\./);
    f.saveElsewhere();
    fireEvent.click(screen.getByRole("button", { name: "Read current configuration" }));
    await screen.findByText(/^A saved configuration this window did not review is waiting to be applied\./);
    expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull();
    expect(f.applies()).toBe(1);
  });

  it("offers no Apply for a pending revision found on opening, which this window never reviewed", async () => {
    const f = setup();
    await screen.findByRole("group", { name: "Configuration" });
    f.saveElsewhere();
    fireEvent.click(screen.getByRole("button", { name: "Read current configuration" }));
    await screen.findByText(/^A saved configuration this window did not review is waiting to be applied\./);
    expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull();
    expect(f.applies()).toBe(0);
  });

  it("starts a new draft on the next edit, with nothing left to apply", async () => {
    const f = setup();
    await saveAndApply();
    await screen.findByText(/^Saved and applied\./);
    fireEvent.change(command(), { target: { value: "newer-command" } });
    await screen.findByRole("group", { name: "Unsaved configuration changes" });
    expect(screen.queryByText(/^Saved and applied\./)).toBeNull();
    expect(screen.queryByRole("button", { name: "Apply saved configuration" })).toBeNull();
    expect(f.applies()).toBe(1);
  });
});

describe("the settings form comes first on Config (#1356)", () => {
  const configured: FirstRunStatus = {
    state: "prepared",
    project: "/project",
    workspace: "/workspace",
    sample: FIRST_RUN_SAMPLE,
  };
  const firstRun = (status: FirstRunStatus = configured) =>
    ({
      status: vi.fn<FirstRunBridge["status"]>(async () => ({ ok: true, result: status })),
      choose: vi.fn<FirstRunBridge["choose"]>(),
      prepare: vi.fn<FirstRunBridge["prepare"]>(),
      connect: vi.fn<FirstRunBridge["connect"]>(),
    }) satisfies FirstRunBridge;
  const precedes = (a: Element, b: Element) => Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);

  it("puts the form first and folds a finished setup below it, with no diagnostics in this build", async () => {
    setup({ firstRun: firstRun() });
    const form = await screen.findByRole("group", { name: "Configuration" });
    const setupRegion = await screen.findByRole("region", { name: "First-run project setup" });
    const body = form.closest(".orrery-config__body")!;
    const first = body.querySelector("section, [role='group']");
    expect(first === form || first?.contains(form) || form.contains(first)).toBe(true);
    expect(precedes(form, setupRegion)).toBe(true);
    expect(screen.queryByRole("region", { name: "Local diagnostics" })).toBeNull();
    // Folded to its heading: the steps are not drawn or reachable until asked for.
    const show = within(setupRegion).getByRole("button", { name: "Show project setup" });
    expect(show.getAttribute("aria-expanded")).toBe("false");
    expect(within(setupRegion).queryByRole("button", { name: "Connect selected local workspace" })).toBeNull();
    fireEvent.click(show);
    expect(within(setupRegion).getByRole("button", { name: "Hide project setup" }).getAttribute("aria-expanded")).toBe(
      "true",
    );
    expect(within(setupRegion).getByRole("button", { name: "Connect selected local workspace" })).toBeTruthy();
    // The headings still read in order: Config's sections, then setup's own.
    const headings = [...document.querySelectorAll("h1, h2, h3")].map((h) => Number(h.tagName[1]));
    headings.forEach((level, index) => {
      if (index > 0) expect(level - headings[index - 1]!).toBeLessThanOrEqual(1);
    });
  });

  it("keeps setup first and open on a fresh install, even when a default configuration reads", async () => {
    setup({ firstRun: firstRun({ state: "selection-required", reason: "No workspace is set up yet." }) });
    const form = await screen.findByRole("group", { name: "Configuration" });
    const setupRegion = await screen.findByRole("region", { name: "First-run project setup" });
    expect(precedes(setupRegion, form)).toBe(true);
    expect(within(setupRegion).queryByRole("button", { name: "Show project setup" })).toBeNull();
    expect(within(setupRegion).getByRole("button", { name: "Choose project and empty workspace" })).toBeTruthy();
  });

  it("keeps setup first and open while there is no configuration to read", async () => {
    setup({
      unreadable: true,
      firstRun: firstRun({ state: "selection-required", reason: "No workspace is set up yet." }),
    });
    await screen.findByText("Read configuration");
    const setupRegion = await screen.findByRole("region", { name: "First-run project setup" });
    expect(within(setupRegion).queryByRole("button", { name: "Show project setup" })).toBeNull();
    expect(within(setupRegion).getByRole("button", { name: "Choose project and empty workspace" })).toBeTruthy();
  });

  it("folds the raw permissions file until asked for, and opens it for orrery://config/permissions", async () => {
    setup();
    await screen.findByRole("group", { name: "Configuration" });
    expect(screen.queryByLabelText("orrery.permissions.json")).toBeNull();
    const show = screen.getByRole("button", { name: "Show orrery.permissions.json" });
    expect(show.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(show);
    expect(screen.getByLabelText("orrery.permissions.json")).toBeTruthy();
    cleanup();
    setup({ open: "permissions" });
    const file = await screen.findByLabelText<HTMLTextAreaElement>("orrery.permissions.json");
    await waitFor(() => expect(document.activeElement).toBe(file));
    expect(screen.getByRole("button", { name: "Hide orrery.permissions.json" }).getAttribute("aria-expanded")).toBe(
      "true",
    );
  });

  it("lands on the permissions file again when the same link is repeated after folding it", async () => {
    const f = setup();
    await screen.findByRole("group", { name: "Configuration" });
    f.route({ open: "permissions" });
    const file = await screen.findByLabelText<HTMLTextAreaElement>("orrery.permissions.json");
    await waitFor(() => expect(document.activeElement).toBe(file));
    // Again after folding it by hand.
    fireEvent.click(screen.getByRole("button", { name: "Hide orrery.permissions.json" }));
    expect(screen.queryByLabelText("orrery.permissions.json")).toBeNull();
    f.route({ open: "permissions" });
    expect(await screen.findByLabelText("orrery.permissions.json")).toBeTruthy();
  });
});

describe("permissions edited in one place (#1365)", () => {
  it("edits the configured rules on Agents, keeps them across navigation, and saves them only once confirmed", async () => {
    const f = setup({ policy: true });
    await screen.findByRole("group", { name: "Configuration" });
    // Edited on Agents while Configuration is not on screen.
    fireEvent.click(screen.getByRole("button", { name: "Go to Runs" }));
    const configured = await screen.findByRole("region", { name: "Configured rules" });
    expect(within(configured).getByText("deny execute running git push")).toBeTruthy();
    fireEvent.click(within(configured).getByRole("button", { name: "Decision, currently deny" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "ask" }));
    fireEvent.click(within(configured).getByRole("button", { name: "When no rule matches, currently ask" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Orrery's defaults" }));
    fireEvent.click(within(configured).getByRole("button", { name: "Add a rule" }));
    expect(within(configured).getAllByRole("button", { name: /^Remove configured rule/ })).toHaveLength(2);
    fireEvent.click(within(configured).getByRole("button", { name: "Remove configured rule 2" }));
    // Nothing is written from Agents: the settings draft holds it, saved through Configuration's review.
    expect(f.writes).toHaveLength(0);
    fireEvent.click(within(configured).getByRole("button", { name: "Review and save in Settings" }));
    expect(f.opened.at(-1)).toBe("orrery://config/settings");

    // The route lands on Configuration with the edit still in its draft.
    fireEvent.click(screen.getByRole("button", { name: "Back to Config" }));
    await screen.findByRole("group", { name: "Configuration" });
    fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
    await screen.findByText("Review configuration changes");
    expect(f.writes[0]?.edits).toEqual([
      { kind: "set", path: ["agents", 0, "permissions", "rules", 0, "decision"], value: "ask" },
      { kind: "remove", path: ["agents", 0, "permissions", "default"] },
      {
        kind: "insert",
        path: ["agents", 0, "permissions", "rules"],
        index: 1,
        value: { match: { kind: "read", scope: "workspace" }, decision: "ask" },
      },
      { kind: "remove", path: ["agents", 0, "permissions", "rules", 1] },
    ]);
    expect(f.writes.every((write) => write.validateOnly)).toBe(true);

    // A permission change is not saved until it is confirmed.
    const save = screen.getByRole("button", { name: "Save and apply" });
    expect(save.getAttribute("title")).toBe("Confirm the reviewed permission-policy changes first.");
    fireEvent.click(save);
    await act(async () => {});
    expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(0);
    fireEvent.click(screen.getByRole("checkbox", { name: "Confirm the reviewed permission-policy changes" }));
    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
    await waitFor(() => expect(f.writes.filter((write) => !write.validateOnly)).toHaveLength(1));
    await waitFor(() => expect(f.applies()).toBe(1));
    const written = parseYaml(f.writes.find((write) => !write.validateOnly)!.text ?? "") as {
      agents: { permissions: unknown }[];
    };
    expect(written.agents[0]!.permissions).toEqual({
      rules: [{ match: { kind: "execute", command: "git push" }, decision: "ask" }],
    });
  });

  it("links Configuration's permissions to Agents rather than listing them a second time", async () => {
    const f = setup();
    await screen.findByRole("group", { name: "Configuration" });
    const section = await screen.findByRole("region", { name: "Permissions" });
    expect(within(section).queryByRole("listitem", { name: /Remove/ })).toBeNull();
    fireEvent.click(within(section).getByRole("button", { name: "Edit permissions for claude" }));
    expect(f.opened.at(-1)).toBe("orrery://agent/claude/permissions");
  });
});
