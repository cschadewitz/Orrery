// What the guards for Cline, Copilot CLI and OpenCode make of a launch, a setting, a question and a prompt.
// Most cases are one that passes with a few things in it changed. The Rust test asks for many more by their
// number (`seeded`).
import {
  chmodSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import {
  CLINE_KEY_VARIABLE,
  clineBoundedOptionId,
  clineConfigDir,
  clineFileProblems,
  clineGrantingOption,
  clineProfileProblems,
  clineReadable,
  clineRefusal,
  isClineAgent,
  normalizeClinePermissionRequest,
} from "../../../packages/agents/src/providers/cline.js";
import {
  boundedOptionId,
  copilotCliProfileProblems,
  copilotHomeProblems,
  grantingOption,
  isCopilotCliAgent,
  parseCopilotCliVersion,
  startsWithSlashCommand,
} from "../../../packages/agents/src/providers/copilot-cli.js";
import {
  isOpenCodeAgent,
  openCodeBoundedAnswer,
  openCodeConfigProblems,
  openCodePathCustodyProblems,
  openCodePolicyProblems,
  openCodeProfileDirProblems,
  openCodeProfileProblems,
  openCodeSlashCommand,
} from "../../../packages/agents/src/providers/opencode.js";

const setOf = (names) => (names === null ? undefined : new Set(names));

/** A path that is not absolute is resolved from where the process runs. */
const anywhere = (text) => text.replace(`${process.cwd()}/`, "<here>/");

/** Makes `path`, a directory that everybody may read, and those above it up to `root`. */
function directories(root, path) {
  if (path === root) return;
  directories(root, dirname(path));
  try {
    mkdirSync(path);
    chmodSync(path, 0o755);
  } catch {
    // It is there, or what is above it is no directory: then nothing under it can be made either.
  }
}

/** Whether `path` or a directory above it, up to `root`, is a link. */
function throughLink(root, path) {
  if (path === root) return false;
  return throughLink(root, dirname(path)) || lstatSync(path, { throwIfNoEntry: false })?.isSymbolicLink() === true;
}

/**
 * Puts `entries` under `root`, one after another. What cannot be made is left out, in both languages, and so is what
 * would be made through a link of an earlier entry: that one may lead out of `root`, to /etc/hosts for example.
 */
function place(root, entries) {
  for (const { path, kind, mode, text } of entries)
    try {
      const at = join(root, path);
      if (throughLink(root, at)) continue;
      directories(root, dirname(at));
      if (kind === "directory") directories(root, at);
      else if (kind === "link") symlinkSync(text.replace("<dir>", root), at);
      else writeFileSync(at, text);
      if (kind !== "link") chmodSync(at, mode);
    } catch {
      // As above.
    }
}

const answers = {
  opencode: ({ agent, ambient, host, platform, arch, fromSecrets }) => ({
    is: isOpenCodeAgent(agent),
    problems: openCodeProfileProblems(agent, ambient, host, platform, arch, setOf(fromSecrets)),
    policy: openCodePolicyProblems(agent),
  }),
  "opencode-config": ({ config, layer }) => openCodeConfigProblems(config, layer ?? undefined),
  copilot: ({ agent, ambient, host, session, fromSecrets }) => ({
    is: isCopilotCliAgent(agent),
    problems: copilotCliProfileProblems(agent, ambient, host, session, setOf(fromSecrets)).map(anywhere),
  }),
  cline: ({ agent, ambient, host, fromSecrets }) => ({
    is: isClineAgent(agent),
    configDir: clineConfigDir(agent) ?? null,
    problems: clineProfileProblems(
      agent,
      fromSecrets === null ? ambient : { values: ambient, fromSecrets: new Set(fromSecrets) },
      host,
    ),
  }),
  ask: ({ request, chosen }) => ({
    refusal: clineRefusal(request) ?? null,
    call: normalizeClinePermissionRequest(request, "/work/here").toolCall,
    cline: clineBoundedOptionId(request, chosen ?? undefined) ?? null,
    copilot: boundedOptionId(request, chosen ?? undefined) ?? null,
    opencode: openCodeBoundedAnswer(request, chosen ?? undefined) ?? null,
  }),
  /** What is wrong with the profiles that are found on the disk. */
  disk: async ({ entries, copilot, opencode, custody, cline }) => {
    const root = mkdtempSync(join(realpathSync(tmpdir()), "guards-"));
    const real = (path) => path.replace("<dir>", root);
    const said = (problems) => problems.map((problem) => problem.replaceAll(root, "<dir>"));
    try {
      place(root, entries);
      return {
        copilot: said(await copilotHomeProblems(real(copilot))),
        opencode: said(
          await openCodeProfileDirProblems({ XDG_CONFIG_HOME: real(opencode.config), HOME: real(opencode.home) }),
        ),
        custody: said(await openCodePathCustodyProblems(real(custody), "HOME")),
        // Some are in the order in which the disk lists the files.
        cline: said(clineFileProblems(real(cline.config), real(cline.cwd), real(cline.home))).sort(),
      };
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  },
  /** What Orrery reads of a message from Cline, and what it answers itself. */
  wire: async ({ message }) => {
    const refused = [];
    const passed = [];
    const written = new ReadableStream({
      start(controller) {
        controller.enqueue(message);
        controller.close();
      },
    });
    try {
      for await (const read of clineReadable(written, "/work/here", "a", (reply) => refused.push(reply)))
        passed.push(read);
    } catch {
      // The TypeScript ends the session where a call is no call at all.
      return null;
    }
    return { passed, refused };
  },
  said: ({ prompt, option, value, version }) => ({
    copilotCommand: startsWithSlashCommand(prompt),
    opencodeCommand: openCodeSlashCommand(prompt),
    copilotGrants: grantingOption(option, value),
    clineGrants: clineGrantingOption(option, value),
    version: parseCopilotCliVersion(version) ?? null,
  }),
};

/** mulberry32, so that a case is known by its number. */
function numbers(seed) {
  let state = seed;
  const next = () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  for (let i = 0; i < 10; i++) next();
  return next;
}

/** Makes up the input of a case. */
class Maker {
  constructor(random) {
    this.random = random;
  }
  below(n) {
    return Math.floor(this.random() * n);
  }
  chance(part) {
    return this.random() < part;
  }
  pick(list) {
    return list[this.below(list.length)];
  }
  some(list, most) {
    return Array.from({ length: this.below(most + 1) }, () => this.pick(list));
  }

  /** `list` with a thing or two taken out, put in, or in another place. */
  shuffled(list, others, part = 0.6) {
    const copy = [...list];
    while (this.chance(part)) {
      const at = this.below(copy.length + 1);
      const what = this.below(4);
      if (what === 0) copy.splice(at, 1);
      else if (what === 1) copy.splice(at, 0, ...copy.splice(this.below(copy.length + 1), 1));
      else copy.splice(at, 0, this.pick(others));
      part /= 1.5;
    }
    return copy;
  }

  /** `variables` with a few of them left out or with another value, and others beside them. */
  environment(variables, names, values, part = 0.6) {
    const entries = Object.entries(variables);
    while (this.chance(part)) {
      const what = this.below(4);
      const at = this.below(Math.max(1, entries.length));
      if (what === 0) entries.splice(at, 1);
      else if (what === 1 && entries.length) entries[at] = [entries[at][0], this.pick(values)];
      else entries.splice(at, 0, [this.pick(names), this.pick(values)]);
      part /= 1.4;
    }
    return Object.fromEntries(entries);
  }

  agent(base, { commands, args, names, values, runners }) {
    const command = this.chance(0.75) ? base.command : this.pick([...commands, ...runners]);
    const env = this.environment(base.env, names, values);
    for (const name of Object.keys(env)) if (this.chance(0.06)) env[name] = { secret: "s" };
    if (this.chance(0.2)) env[this.pick(names)] = { secret: "s" };
    return {
      id: "a",
      ...(this.chance(0.1) ? { type: this.pick(["acp", "orrery-daemon"]) } : {}),
      command,
      args: this.shuffled(base.args, args),
      env,
      mcpServers: this.chance(0.1) ? [{ type: "stdio", name: "m", command: "c", args: [], env: {} }] : [],
      permissions: base.permissions ?? { rules: [] },
    };
  }

  launch(base, all) {
    return {
      agent: this.agent(base, all),
      ambient: this.environment({ PATH: "/bin", HOME: "/home/me" }, all.names, all.values.filter(isText), 0.4),
      host: this.chance(0.95) ? "local" : "ssh",
      fromSecrets: this.chance(0.6) ? null : this.some(all.names, 2),
    };
  }

  /** `value` with one place in it changed. */
  changed(value, junk) {
    const copy = structuredClone(value);
    const places = [];
    const walk = (node) => {
      if (node === null || typeof node !== "object") return;
      for (const key of Object.keys(node)) {
        places.push([node, key]);
        walk(node[key]);
      }
    };
    walk(copy);
    if (!places.length) return copy;
    const [node, key] = this.pick(places);
    const what = this.random();
    if (what < 0.25 && !Array.isArray(node)) delete node[key];
    else if (what < 0.45 && !Array.isArray(node)) node[this.pick(junk.keys)] = this.pick(junk.values);
    else if (what < 0.55) {
      const [other, from] = this.pick(places);
      node[key] = structuredClone(other[from]);
    } else node[key] = this.pick(junk.values);
    // A copy of what holds it may hold itself now.
    return structuredClone(copy);
  }
}

const isText = (value) => typeof value === "string";
const RUNNERS = ["npx", "/usr/bin/pnpx", "bunx", "NPM", "C:\\x\\pnpm.exe", "bun", "node"];
const PATHS = ["/p", "/p/", "/p//q", "/p/../q", "./p", "p", "C:\\p", "C:/p", "\\p", "//p", "/p/.", "/", "~", "/é"];
const TRUTHS = ["", " ", "0", "1", " 1\n", "true", "TRUE", "yes", "no", "Off", "n", "false", "\u00a0false", "local"];

const OPENCODE = {
  command: "/opt/opencode",
  args: ["acp", "--pure", "--hostname", "127.0.0.1", "--port", "0"],
  env: {
    HOME: "/p/home",
    XDG_CONFIG_HOME: "/p/config",
    OPENCODE_CONFIG: "/p/opencode.json",
    OPENCODE_PERMISSION: "{}",
    OPENCODE_DISABLE_PROJECT_CONFIG: "1",
    OPENCODE_PURE: "1",
    OPENCODE_DISABLE_AUTOUPDATE: "true",
  },
};
const OPENCODE_CHOICES = {
  commands: ["opencode", "C:\\x\\OpenCode.exe", "/opt/opencode.cmd", "./opencode", "/opt/OPENCODE", "opencode.exe"],
  runners: RUNNERS,
  args: [
    "acp",
    "--pure",
    "--pure=1",
    "--hostname",
    "--hostname=127.0.0.1",
    "--hostname=0.0.0.0",
    "--hostname=",
    "--port=0",
    "--port=0=1",
    "--port",
    "80",
    "--log-level",
    "--log-level=DEBUG",
    "--print-logs",
    "=x",
    "",
    "-",
    "serve",
    "opencode-ai",
    "opencode-ai@1.19.4",
    "@opencode/cli@latest",
    "opencode-linux-x64",
    "opencode-linux-",
  ],
  names: [
    "HOME",
    "XDG_CONFIG_HOME",
    "OPENCODE_CONFIG",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_PERMISSION",
    "OPENCODE_PURE",
    "OPENCODE_DISABLE_AUTOUPDATE",
    "OPENCODE_EXPERIMENTAL",
    "OPENCODE_FAKE_VCS",
    "OPENCODE_OTHER",
  ],
  values: [...PATHS, ...TRUTHS],
};
const THINK = [
  { match: { kind: "think", titlePattern: "^task$" }, decision: "deny" },
  { match: { kind: "think" }, decision: "deny" },
  { match: { titlePattern: "TASK" }, decision: "deny" },
  { match: { kind: "think" }, decision: "allow" },
  { match: { kind: "execute" }, decision: "deny" },
  { match: { titlePattern: "^t" }, decision: "ask" },
];

const COPILOT = {
  command: "/opt/copilot",
  args: ["--acp", "--no-auto-update"],
  env: { COPILOT_HOME: "/p/copilot", COPILOT_AUTO_UPDATE: "false", GH_TOKEN: { secret: "s" } },
};
const COPILOT_CHOICES = {
  commands: ["copilot", "C:\\x\\Copilot.EXE", "/opt/copilot.cmd", "./copilot", "\\copilot", "/opt/copilot/"],
  runners: RUNNERS,
  args: [
    "--acp",
    "--acp=1",
    "--no-auto-update",
    "--allow-all",
    "--allow-all-tools=x",
    "--allow-tool",
    "--yolo",
    "--YOLO",
    "--add-dir=/",
    "--port",
    "--resume=1",
    "-p",
    "--mode",
    "--mode=interactive",
    "--mode=",
    "--mode=plan=x",
    "interactive",
    "autopilot",
    "=",
    "",
    "@github/copilot",
    "@github/copilot@latest",
  ],
  names: [
    "COPILOT_HOME",
    "COPILOT_AUTO_UPDATE",
    "COPILOT_ALLOW_ALL",
    "COPILOT_PLAN_THEN_AUTOPILOT",
    "COPILOT_ASSISTED_APPROVAL",
    "COPILOT_GITHUB_TOKEN",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "COPILOT_PROVIDER_API_KEY",
    "COPILOT_PROVIDER_API_KEY_COMMAND",
    "copilot_home",
    "OTHER",
  ],
  values: [...PATHS, ...TRUTHS],
};

const CLINE = {
  command: "/opt/cline",
  args: ["--acp", "--config", "/p/cline"],
  env: { CLINE_SESSION_BACKEND_MODE: "local", CLINE_NO_AUTO_UPDATE: "1", [CLINE_KEY_VARIABLE]: { secret: "s" } },
};
const CLINE_CHOICES = {
  commands: ["cline", "C:\\x\\Cline.CMD", "C:cline.exe", "./cline", "/opt/cline.cmd.exe", "/opt/clines"],
  runners: RUNNERS,
  // Not a name that every object has: the TypeScript takes `constructor` for a flag that it knows.
  args: [
    "--acp",
    "--acp=",
    "--config",
    "--config=/p/other",
    "--config=C:\\p",
    "--config=",
    "--config=p",
    "--thinking",
    "--thinking=high",
    "--reasoning-effort",
    "--reasoning-effort=low",
    "--yolo",
    "-y",
    "--auto-approve=false",
    "--auto-approve",
    "cline",
    "cline@3",
    "cline-x",
    "",
    "=",
    "/p",
  ],
  names: [
    "HOME",
    "CLINE_API_KEY",
    "CLINE_PROVIDER",
    "CLINE_MODEL",
    "CLINE_SESSION_BACKEND_MODE",
    "CLINE_NO_AUTO_UPDATE",
    "CLINE_DIR",
    "cline_dir",
    "Cline_é",
    "CLINE",
    "CLINÉ_X",
    "CLINE_\u{10000}",
    "CLINE_\uffff",
  ],
  values: [...PATHS, ...TRUTHS],
};

const CONFIG = {
  $schema: "https://opencode.ai/config.json",
  autoupdate: false,
  share: "disabled",
  plugin: [],
  mcp: {},
  lsp: false,
  formatter: false,
  permission: {
    "*": "ask",
    bash: { "*": "ask", "rm *": "deny" },
    task: "deny",
    webfetch: "deny",
    websearch: { "*": "deny" },
    external_directory: "deny",
  },
  agent: { build: { permission: { edit: "ask" } }, plan: { disable: true } },
};
const CONFIG_JUNK = {
  keys: [
    "*",
    "t*",
    "web*",
    "?ask",
    "task",
    "web?etch",
    "external_directory",
    "command",
    "agent",
    "theme",
    "7",
    "build",
  ],
  values: [
    null,
    true,
    false,
    0,
    1.5,
    "",
    "ask",
    "deny",
    "allow",
    "ALLOW",
    "build",
    "disabled",
    [],
    [1],
    {},
    { "*": "ask" },
    { "*": "deny", "x *": "ask" },
    { "x *": "ask", "*": "deny" },
    { permission: { "*": "ask" } },
    { permission: { task: "allow" }, model: "m" },
  ],
};

const TITLES = [
  "editor",
  "editor: a.ts",
  "read_files: x: y",
  " read_files : x",
  "read_files",
  "apply_patch",
  "run_commands: ls",
  "run_commands",
  "spawn_agent: go",
  "search_codebase",
  "fetch_web_content: x",
  "skills",
  "team__spawn",
  "Editor",
  "editor:a",
  "",
  ": editor",
  "\ufeffeditor\u2003: x",
  "constructor",
];
const PATCHES = [
  "*** Begin Patch\n*** Add File: a.ts\n+x\n*** End Patch",
  "*** Delete File: a\r\n*** Delete File: /b c \r\n",
  "*** Update File: a\n*** Move to: ../b",
  " *** Delete File:  a",
  "*** Delete File: \n*** Add File:a",
  "*** Delete File: a\u2028*** Add File: b",
  "*** Delete File: a\rb",
  "**** Add File: a",
  "",
];
const INPUTS = [
  null,
  "",
  " ",
  "a.ts",
  7,
  true,
  [],
  ["a", "b/../c"],
  ["a", ""],
  ["a", 3],
  [["a"]],
  [{ path: "a" }, "b"],
  [{ command: "ls", args: ["-l", "a b", "it's", ""] }, "echo $X"],
  [{ command: "ls", args: ["-l", 3] }],
  [{ command: "ls", args: null }],
  {},
  { path: "a", file_path: "b" },
  { path: "", filePath: "/abs/../b" },
  { path: 3, notebook_path: "n.ipynb" },
  { files: ["a", { path: "b" }] },
  { files: [], paths: ["c"] },
  { files: null, paths: ["c"] },
  { file_paths: "a", path: "z" },
  { paths: { file_path: "p" } },
  { commands: ["ls", { command: "rm", args: ["-rf", "/"] }], command: "x" },
  { commands: "ls -l" },
  { commands: [] },
  { cmd: "ls; rm", command: "x" },
  { cmd: 4, command: "a b", args: ["c d"] },
  { command: "ls", args: [4] },
  { command: "ls", args: "x" },
  { command: '\\"$`\n!', args: ["\u00a0", "~", "a=b", "%PATH%"] },
  { command: ["ls"] },
  ...PATCHES,
  ...PATCHES.map((input) => ({ input })),
];
const KINDS = ["allow_once", "allow_always", "reject_once", "reject_always"];

const WIRE_JUNK = {
  keys: [
    "id",
    "method",
    "params",
    "result",
    "toolCall",
    "options",
    "title",
    "rawInput",
    "locations",
    "kind",
    "name",
    "7",
  ],
  values: [null, 0, 1.5, "", "1", "editor", "reject_once", "session/request_permission", [], [null], {}, { path: "a" }],
};

const TEXTS = [
  "{}",
  "",
  " ",
  "{",
  "[]",
  "null",
  '"x"',
  "\ufeff{}",
  '{"$schema":"x"}',
  '{"$schema":"x","theme":"a","7":1}',
  '// a comment\n  // and another\r\n{"banner":"never","beep":true}',
  '{"banner":1} // after',
  '{"model":"m","trustedFolders":["/"]}',
  '{"firstLaunchAt":"now","loggedInUsers":[],"copilotTokens":{}}',
  '{"constructor":1,"toString":2}',
  '{"approvals":{"a":[],"b":{"c":false}}}',
  '{"approvals":{"a":[1]}}',
  '{"approvals":{"a":{"b":true}}}',
  '{"approvals":"all"}',
  '{"mcpServers":{}}',
  '{"mcpServers":{"a":{}}}',
  '{"mcpServers":["a"]}',
  '{"mcpServers":"abc"}',
  '{"toolAutoApprove":true}',
  '{"toolAutoApprove":"true"}',
  '{"toolAutoApprove":false}',
];
const COPILOT_HOME = [
  "config.json",
  "settings.json",
  "settings.json.lock",
  "permissions-config.json",
  "logs",
  "session-state",
  "session-store.db",
  "installed-plugins",
  "installed-plugins/a",
  "mcp-config.json",
  "\u00e9",
  "\u{10000}",
  "\uffff",
  "Z",
].map((name) => `home/copilot/${name}`);
const OPENCODE_DIRS = ["home/config/opencode", "home/.opencode"].flatMap((dir) => [
  dir,
  ...["config.json", "opencode.json", "opencode.jsonc", "package.json", "bun.lock", ".gitignore", "node_modules"].map(
    (name) => `${dir}/${name}`,
  ),
  ...["agent", "command/x.md", "Plugin", "node_modules/x"].map((name) => `${dir}/${name}`),
]);
const CLINE_FILES = [
  "cline",
  "cline/data",
  "cline/data/settings",
  "cline/data/settings/providers.json",
  "cline/data/settings/global-settings.json",
  "cline/data/settings/cline_mcp_settings.json",
  "cline/data/settings/other.json",
  "cline/hooks",
  "cline/hooks/x",
  "cline/plugins",
  "cline/rules",
  "home/Documents/Cline/Hooks",
  "home/Documents/Cline/Hooks/x",
  "home/Documents/Cline/Plugins",
  "home/.agents/plugins/x",
  "home/.cline",
  "work/.git",
  "work/.cline/hooks",
  "work/.cline/plugins/x",
  "work/.clinerules/hooks/x",
  "work/here",
  "work/here/.git",
  "work/here/.clinerules/hooks",
  "work/here/.cline/plugins",
];
const TARGETS = [
  "<dir>",
  "<dir>/home",
  "<dir>/nowhere",
  "<dir>/cline/data",
  "here",
  "..",
  "/nowhere/at/all",
  "/etc/hosts",
];

const inputs = {
  opencode(make) {
    const permissions = { rules: make.some(THINK, 3) };
    if (make.chance(0.2)) permissions.default = make.pick(["ask", "allow", "deny"]);
    return {
      ...make.launch({ ...OPENCODE, permissions }, OPENCODE_CHOICES),
      platform: make.pick(["linux", "linux", "linux", "darwin", "win32", "freebsd"]),
      arch: make.pick(["x64", "x64", "arm64"]),
    };
  },
  "opencode-config"(make) {
    let config = CONFIG;
    while (make.chance(0.6)) config = make.changed(config, CONFIG_JUNK);
    if (make.chance(0.03)) config = make.pick(CONFIG_JUNK.values);
    const { permission } = config ?? {};
    let layer = permission === undefined ? null : JSON.stringify(permission);
    if (make.chance(0.1)) layer = JSON.stringify(permission, null, 1) ?? "";
    if (make.chance(0.1)) layer = make.pick([null, "", "{", "null", '{"*":"ask"}', JSON.stringify(CONFIG.permission)]);
    return { config, layer };
  },
  copilot: (make) => ({
    ...make.launch(COPILOT, COPILOT_CHOICES),
    session: make.environment({}, COPILOT_CHOICES.names, COPILOT_CHOICES.values, 0.3),
  }),
  cline: (make) => {
    const input = make.launch(CLINE, CLINE_CHOICES);
    // What the agent's own environment says is in the launch of a real start as well.
    if (input.fromSecrets !== null)
      for (const [name, value] of Object.entries(input.agent.env))
        if (isText(value) && make.chance(0.9)) input.ambient[name] = value;
    return input;
  },
  ask(make) {
    const toolCall = { toolCallId: "t" };
    if (make.chance(0.95)) toolCall.title = make.chance(0.05) ? null : make.pick(TITLES);
    if (make.chance(0.4)) toolCall.kind = make.pick(["read", "edit", "other", "think", "execute"]);
    if (make.chance(0.95)) toolCall.rawInput = make.pick(INPUTS);
    if (make.chance(0.1)) toolCall.locations = make.pick([[], [{ path: "/x" }]]);
    const options = make
      .some(KINDS, 5)
      .map((kind) => ({ optionId: make.pick(["a", "b", "c", "d", ""]), name: "n", kind }));
    return { request: { sessionId: "s", toolCall, options }, chosen: make.pick([null, "a", "b", "c", "d", "", "e"]) };
  },
  disk(make) {
    const entry = (path) => {
      const kind = make.pick(["directory", "directory", "file", "file", "file", "link"]);
      const right = kind === "directory" ? 0o755 : 0o644;
      const mode = make.chance(0.85) ? right : make.pick([0o700, 0o600, 0o775, 0o757, 0o777, 0o1777, 0o666]);
      // Whoever runs this may read all of it.
      const readable = kind === "directory" ? mode | 0o700 : mode;
      const text = kind === "link" ? make.pick(TARGETS) : make.pick(TEXTS);
      return { path, kind, mode: readable, text: kind === "directory" ? "" : text };
    };
    // Most often what belongs there, so that more than the first thing is looked at.
    const usual = [
      { path: "home/copilot", kind: "directory", mode: 0o755, text: "" },
      { path: "cline/data/settings/providers.json", kind: "file", mode: 0o600, text: "{}" },
      { path: "work/here", kind: "directory", mode: 0o755, text: "" },
    ].filter(() => make.chance(0.9));
    const others = [
      ...make.some(COPILOT_HOME, 3),
      ...make.some(OPENCODE_DIRS, 3),
      ...make.some(CLINE_FILES, 4),
      ...make.some(["home", "work", "home/copilot", "work/here"], 1).filter(() => make.chance(0.3)),
    ].map(entry);
    const other = (path, ways) => (make.chance(0.8) ? path : make.pick(ways));
    return {
      entries: make.chance(0.8) ? [...usual, ...others] : [...others, ...usual],
      copilot: other("<dir>/home/copilot", ["<dir>/home/copilot/", "<dir>/home/new/copilot", "<dir>/work/.git/x"]),
      opencode: { config: other("<dir>/home/config", ["<dir>/cline", ""]), home: other("<dir>/home", ["<dir>/", ""]) },
      custody: make.pick([
        "<dir>/home",
        "<dir>/home/copilot",
        "<dir>/home/config/opencode/config.json",
        "<dir>/cline/data/settings",
        "<dir>/cline/./data",
        "cline",
      ]),
      cline: {
        config: other("<dir>/cline", ["<dir>/cline/", "<dir>/home/.cline/x", "<dir>/work/here/cline", "<dir>/nowhere"]),
        cwd: other("<dir>/work/here", ["<dir>/work", "<dir>/work/here/deep", "<dir>/work/../work"]),
        home: other("<dir>/home", ["<dir>/cline", "<dir>/home/."]),
      },
    };
  },
  wire(make) {
    const { request } = inputs.ask(make);
    let message = make.chance(0.75)
      ? { jsonrpc: "2.0", id: 1, method: "session/request_permission", params: request }
      : make.pick([
          {
            jsonrpc: "2.0",
            id: 0,
            result: {
              protocolVersion: 1,
              agentCapabilities: {},
              agentInfo: { name: "cline", version: make.pick(["3.0.75", "3.0.75", "3.0.76", ""]) },
            },
          },
          { jsonrpc: "2.0", id: 2, result: { stopReason: "end_turn" } },
          { jsonrpc: "2.0", method: "session/update", params: request },
        ]);
    while (make.chance(0.5)) message = make.changed(message, WIRE_JUNK);
    // With an option of no name, the TypeScript selects none, and Rust cancels: neither allows anything.
    if (Array.isArray(message.params?.options))
      for (const option of message.params.options)
        if (option !== null && typeof option === "object" && !isText(option.optionId)) option.optionId = "o";
    return { message };
  },
  said(make) {
    const texts = ["/x", " /x", "\ufeff/x", "\u0085/x", "x /", "", " ", "\n", "\u180e/x", "\\x", "／x"];
    const block = () =>
      make.chance(0.7)
        ? { type: "text", text: make.pick(texts) }
        : make.pick([
            { type: "image", data: "", mimeType: "image/png" },
            { type: "resource_link", name: "/x", uri: "/x" },
          ]);
    return {
      prompt: make.chance(0.4) ? make.pick(texts) : Array.from({ length: make.below(4) }, block),
      option: make.pick(["allow_all", "mode", "auto_approve", "model"]),
      value: make.pick([true, false, "on", "true", "false", "ON", "AutoPilot", "x-autopilot-y", "autop\u0131lot", ""]),
      version: make.pick([
        "GitHub Copilot CLI 1.0.114.",
        "GitHub Copilot CLI 1.0.114-rc.1.\n",
        "GitHub Copilot CLI 1.0",
        "x\nGitHub Copilot CLI 10.20.30-é",
        "github copilot cli 1.0.1",
        "GitHub Copilot CLI ١.٢.٣",
      ]),
    };
  },
};

const recorded = (name) => ({
  run: answers[name],
  *cases({ random }) {
    for (let i = 0; i < 80; i++) yield { input: inputs[name](new Maker(random)) };
  },
});

export default {
  ...Object.fromEntries(Object.keys(answers).map((name) => [name, recorded(name)])),
  /** An input that is known by its number, and the answer to it. */
  seeded: {
    run: async ({ name, seed }) => {
      const input = inputs[name](new Maker(numbers(seed)));
      return { input, answer: await answers[name](input) };
    },
  },
};
