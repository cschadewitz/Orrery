// Whole sessions of agents that say they are Cline, Copilot CLI or OpenCode, under their provider guards
// (packages/agents/src/providers), for orrery-acp: launched, asked, set, told a command, closed. What the agent
// says is made up from a number, by rust/conformance/compare/acp-random-agent.mjs. A few are kept; a test asks for
// others by their numbers (`together`).
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { openAcpSession } from "../../../packages/agents/src/acp-session.js";
import { LocalHost } from "../../../packages/agents/src/hosts/local-host.js";
import {
  CLINE_CLI_VERIFIED_IMAGES,
  COPILOT_CLI_VERIFIED_BUILDS,
  OPENCODE_IMAGES,
  clineGuard,
  copilotCliGuard,
  openCodeGuard,
  withProviderGuards,
} from "../../../packages/agents/src/providers/index.js";
import { AgentSpecSchema } from "../../../packages/core/src/model/agent.js";
import { quietly } from "./quiet.mjs";

const AGENT = fileURLToPath(new URL("../../conformance/compare/acp-random-agent.mjs", import.meta.url));
const REVIEWED = new URL("../../../docs/preparation/opencode-acp-710/opencode.isolated.json", import.meta.url);

/** The programs that the guards know, whatever is there: the agent is started in their place. */
const image = async (sum) => sum;
const PLATFORM = "linux-x64";
const environment = () => ({});
const GUARDS = {
  cline: (root) =>
    clineGuard(() => join(root, "home"), {
      platform: PLATFORM,
      digest: () => image(CLINE_CLI_VERIFIED_IMAGES["3.0.75"][PLATFORM]),
    }),
  copilot: () =>
    copilotCliGuard({
      platform: PLATFORM,
      digest: () => image(COPILOT_CLI_VERIFIED_BUILDS.find((build) => build.platform === PLATFORM).sha256),
      environment,
    }),
  opencode: () =>
    openCodeGuard({
      platform: "linux",
      arch: "x64",
      digest: () => image(OPENCODE_IMAGES[PLATFORM].sha256),
      managedConfig: async () => [],
      environment,
    }),
};

const permissions = {
  default: "ask",
  rules: [
    { match: { kind: "think", titlePattern: "^task$" }, decision: "deny" },
    { match: { kind: "delete" }, decision: "deny" },
    { match: { kind: "read", scope: "workspace" }, decision: "allow" },
  ],
};
/** How each is launched and what is on its disk. `<dir>` is a folder of the test's own. */
const LAUNCHES = {
  cline: () => ({
    files: { "bin/cline": "", "cline/data/settings/providers.json": "{}" },
    agent: {
      id: "agent",
      command: "<dir>/bin/cline",
      args: ["--acp", "--config", "<dir>/cline"],
      env: { CLINE_SESSION_BACKEND_MODE: "local", CLINE_NO_AUTO_UPDATE: "1", HOME: "<dir>/home" },
      permissions,
    },
    steps: [
      { prompt: "go" },
      { set: ["auto_approve", true] },
      { set: ["auto_approve", false] },
      { set: ["model", "large"] },
      { prompt: "/settings" },
      { prompt: "again" },
    ],
  }),
  copilot: () => ({
    files: { "bin/copilot": "", "copilot/config.json": "{}" },
    agent: {
      id: "agent",
      command: "<dir>/bin/copilot",
      args: ["--acp", "--stdio", "--no-auto-update", "--disable-builtin-mcps", "--no-ask-user"],
      env: { COPILOT_HOME: "<dir>/copilot", COPILOT_AUTO_UPDATE: "false" },
      permissions,
    },
    steps: [
      { prompt: "go" },
      { set: ["allow_all", "on"] },
      { set: ["mode", "https://a.example/#autopilot"] },
      { set: ["model", "large"] },
      { prompt: "/allow-all" },
      { prompt: " again" },
    ],
  }),
  opencode: () => {
    const config = readFileSync(REVIEWED, "utf8");
    return {
      files: { "bin/opencode": "", "opencode.json": config },
      agent: {
        id: "agent",
        command: "<dir>/bin/opencode",
        args: ["acp", "--hostname", "127.0.0.1", "--port", "0", "--pure"],
        env: {
          HOME: "<dir>/home",
          XDG_CONFIG_HOME: "<dir>/home/config",
          OPENCODE_CONFIG: "<dir>/opencode.json",
          OPENCODE_CONFIG_DIR: "",
          OPENCODE_CONFIG_CONTENT: "",
          OPENCODE_DISABLE_PROJECT_CONFIG: "1",
          OPENCODE_DISABLE_AUTOUPDATE: "1",
          OPENCODE_PURE: "1",
          OPENCODE_PERMISSION: JSON.stringify(JSON.parse(config).permission),
        },
        permissions,
      },
      steps: [
        { prompt: "go" },
        { set: ["mode", "plan"] },
        { set: ["mode", "build"] },
        { set: ["model", "large"] },
        { prompt: "/init" },
        { prompt: "again" },
      ],
    };
  },
};

const text = (value) => (typeof value === "string" ? value : JSON.stringify(value ?? "").replace(/^""$/, ""));
const said = (names, of) =>
  Object.fromEntries(names.filter((name) => of[name] && typeof of[name] === "string").map((name) => [name, of[name]]));
const choice = (of) => ({ value: text(of.value), name: text(of.name), ...said(["description"], of) });
/**
 * Settings as Rust has them. Nobody checks what an agent answers: what is missing is empty there, what is no text
 * is its JSON, and the value alone says whether one is a switch.
 */
const settings = (options) =>
  options.map((of) => ({
    ...(typeof of.currentValue === "boolean"
      ? { type: "boolean", currentValue: of.currentValue }
      : {
          type: "select",
          currentValue: text(of.currentValue),
          options: (of.options ?? []).map((option) =>
            "group" in option
              ? { group: text(option.group), name: text(option.name), options: option.options.map(choice) }
              : choice(option),
          ),
        }),
    id: text(of.id),
    name: text(of.name),
    ...said(["description", "category"], of),
  }));

const failure = (error) => ({ code: error.code ?? null, message: error.message, details: error.details ?? null });

/** All that is told and asked in a session, and all that its agent heard. */
async function session({ product, seed, files, agent, steps }) {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "guarded-"));
  const heard = join(root, "heard.jsonl");
  for (const [path, text] of Object.entries({ "home/.keep": "", "work/.keep": "", "heard.jsonl": "", ...files })) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  }
  const local = new LocalHost({ id: "local", type: "local" });
  const host = Object.create(local);
  host.spawnAgent = (spec, options) =>
    local.spawnAgent({ ...spec, command: process.execPath, args: [AGENT, String(seed), heard, product] }, options);

  const told = [];
  let asks = 0;
  const askPermission = async (request, invocation) => {
    const answers = [...request.options.map((option) => option.optionId), "of nobody", undefined];
    const chosen = answers[asks++ % answers.length];
    told.push({ ask: request, invocation: invocation !== undefined, chosen: chosen ?? null });
    return chosen;
  };
  const open = withProviderGuards(openAcpSession, [GUARDS[product](root)]);
  try {
    const opened = await open({
      host,
      agent: AgentSpecSchema.parse(JSON.parse(JSON.stringify(agent).replaceAll("<dir>", root))),
      cwd: join(root, "work"),
      askPermission,
    });
    told.push({ opened: settings(opened.configOptions) });
    opened.onUpdate((event) => told.push({ update: event.raw }));
    for (const step of steps) {
      try {
        if (step.prompt !== undefined) {
          const { stopReason } = await opened.prompt(step.prompt);
          // Rust has no name for one that is no text.
          told.push({ step, result: { stopReason: typeof stopReason === "string" ? stopReason : "" } });
        } else told.push({ step, result: settings(await opened.setConfigOption(...step.set)) });
      } catch (error) {
        told.push({ step, failed: failure(error) });
      }
    }
    await opened.close();
  } catch (error) {
    told.push({ failed: failure(error) });
  }
  const lines = readFileSync(heard, "utf8").split("\n").filter(Boolean);
  rmSync(root, { recursive: true, force: true });
  // A session that is ended for a setting is closed right after its turn is taken back: the agent hears it or not.
  const messages = lines.map((line) => JSON.parse(line)).filter(({ method }) => method !== "session/cancel");
  const all = JSON.stringify({ told, heard: messages });
  // A write that Orrery asks about by itself has a random id.
  return JSON.parse(all.replaceAll(root, "<dir>").replace(/(orrery-fs)-[0-9a-f-]{36}/g, "$1"));
}

const inputOf = ({ product, seed }) => ({ product, seed, ...LAUNCHES[product]() });

/** Some in which the guards have much to do: a setting that grants all, others that are refused, many questions. */
const KEPT = { cline: [3, 9, 18], copilot: [7, 10], opencode: [10, 13] };

export default {
  session: {
    run: (input) => quietly(() => session(input)),
    cases: Object.entries(KEPT).flatMap(([product, seeds]) =>
      seeds.map((seed) => ({ input: inputOf({ product, seed }) })),
    ),
  },
  /** Sessions that are known by their numbers, beside each other. */
  together: {
    run: (sessions) => {
      const inputs = sessions.map(inputOf);
      return quietly(() => Promise.all(inputs.map(async (input) => ({ input, answer: await session(input) }))));
    },
  },
};
