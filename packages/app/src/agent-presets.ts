/**
 * "Connect an agent" (#1371): one preset per agent product Orrery documents, and "another command".
 *
 * A preset is the documented launch profile and nothing more: the command, the arguments, the
 * environment variable names, the install and sign-in commands a person runs themselves, and the
 * roles suggested for it. Every value here is copied from the page named in `docs`, and
 * `test/agent-presets-docs.test.ts` builds each preset from the paths in that page's own example
 * and requires the same entry back, so a preset cannot drift from the documented profile.
 *
 * Shared by main and the renderer, so it imports nothing from either.
 */

/** A value the person supplies. `path` is an absolute path; `secret` is a secret reference's id. */
export interface AgentPresetField {
  key: string;
  label: string;
  help: string;
  kind: "path" | "secret" | "text";
  required: boolean;
  placeholder?: string;
}

/** An `env` value: a literal, or a secret reference read on the agent's host at spawn (#336). */
export type AgentEnvValue = string | { secret: string };

/** The launch part of an agent entry a preset writes. */
export interface AgentLaunch {
  command: string;
  args: string[];
  env: Record<string, AgentEnvValue>;
  /** Only where the documented profile carries rules of its own (OpenCode). */
  permissions?: { rules: { match: Record<string, string>; decision: "allow" | "deny" | "ask" }[] };
}

/**
 * The agent's own device-code sign-in, which the app can run for the person (#1372): the
 * executable, its arguments and the environment that names the agent's profile, and the origins
 * its sign-in page may be on. The agent creates and keeps the credential; the app only shows the
 * page's host and the code, and opens the page on request.
 */
export interface AgentDeviceSignIn {
  /** Arguments to the entry's own command. */
  args: readonly string[];
  /**
   * The field naming the agent's profile directory, passed under the same variable the launch
   * sets. The sign-in writes there, so main checks it is private to the person and shows it in
   * the confirmation.
   */
  profile: { field: string; variable: string };
  /**
   * The field naming the executable the sign-in runs, when that is not the launch command:
   * Codex launches its ACP adapter, but signs in with the Codex the adapter runs. Absent: the
   * launch command itself (Copilot CLI). Either way, only a build that hashes to the pin runs.
   */
  program?: { field: string };
  /**
   * The sign-in clears what the profile already holds before it starts (Codex's `login` signs
   * out first), so a cancelled or failed one would sign out an existing profile. The app then
   * signs in only to an empty profile, and the person replaces an existing sign-in themselves.
   */
  emptyProfile?: true;
  /** Only a link on one of these is offered (as for a managed server's sign-in, #1236). */
  origins: readonly string[];
  /**
   * The SHA-256 of the builds Orrery verified, by `<platform>-<arch>`. Main runs only a copy of
   * the executable that hashes to the one for this platform, so an agent Orrery has not pinned is
   * signed in by the person, never from the app (Copilot CLI's pin, the same as
   * `COPILOT_CLI_VERIFIED_BUILDS` in @orrery/agents; Codex's, the image in
   * `CODEX_HOOK_VERIFIED_PAIRS`; each held to it by a test).
   */
  verifiedSha256: Readonly<Record<string, string>>;
}

export type AgentPresetKind = "claude" | "codex" | "gemini" | "copilot" | "cline" | "opencode" | "pi" | "custom";

export interface AgentPreset {
  kind: AgentPresetKind;
  /** The product, as the chooser lists it. */
  label: string;
  /** What it is, in one line. */
  summary: string;
  /** The suggested agent id and display name. */
  agentId: string;
  name: string;
  /** The repository page the profile is copied from, with its anchor. */
  docs: string;
  /** The command written when the person changes nothing. Empty: they must give an absolute path. */
  command: string;
  /** The command must be an absolute path (a pinned build Orrery hashes before every start). */
  absoluteCommand: boolean;
  commandHelp: string;
  /** What the person runs to install it. Absent: the docs' setup steps, which are not one command. */
  install?: string;
  /** Said beside `install` (another platform's package, what it does not cover). */
  installNote?: string;
  /**
   * The program the command is an adapter for, when that is a separate install (Claude Code for
   * `claude-agent-acp`). When the adapter is not found on this computer, the sheet also looks for
   * this one, so a person who has the program but not its adapter is told which one is missing.
   */
  adapterFor?: { command: string; label: string };
  /** The values the launch needs from the person. */
  fields: readonly AgentPresetField[];
  /** The agent's own sign-in, for the person to run, given the command and the field values. */
  signIn?: (command: string, values: Readonly<Record<string, string>>) => string;
  /** Where the app can run that sign-in itself (#1372); `signIn` stays the command to copy. */
  deviceSignIn?: AgentDeviceSignIn;
  /** Roles suggested for it. */
  roles: readonly string[];
  /** A limit the person should know before connecting it. */
  caution?: string;
  launch(command: string, values: Readonly<Record<string, string>>): AgentLaunch;
}

/** POSIX single-quoting for a value shown in a command, only when it needs it. */
export function shellWord(value: string): string {
  return /^[A-Za-z0-9_@%+=:,./-]+$/.test(value) ? value : `'${value.replace(/'/g, `'\\''`)}'`;
}

/** A field's value as a shell word, or the placeholder the docs show when it is not given yet. */
function word(values: Readonly<Record<string, string>>, key: string, placeholder: string): string {
  const value = values[key]?.trim();
  return value ? shellWord(value) : placeholder;
}
const commandWord = (command: string): string => (command.trim() ? shellWord(command.trim()) : "<command>");

const secretOr = (value: string | undefined): AgentEnvValue | undefined =>
  value === undefined || value.trim() === "" ? undefined : { secret: value.trim() };

/** Adds a key only when its value is there, so an optional field left empty writes nothing. */
function withOptional(env: Record<string, AgentEnvValue>, key: string, value: AgentEnvValue | undefined) {
  if (value !== undefined) env[key] = value;
  return env;
}

const SECRET_HELP =
  "The id of a secret under secrets: in the configuration, never the key itself. Leave empty to use the agent's own sign-in.";

/**
 * OpenCode's isolated profile, `docs/preparation/opencode-acp-710/orca.opencode.example.yaml` (rename-keep: docs/preparation keeps its names).
 * `OPENCODE_PERMISSION` must equal `opencode.isolated.json`'s `permission`, which the fixture
 * test in `packages/agents` holds to.
 */
const OPENCODE_PERMISSION =
  '{"*":"ask","read":"ask","edit":"ask","glob":"ask","grep":"ask","list":"ask","bash":"ask","todowrite":"ask","external_directory":"deny","task":"deny","webfetch":"deny","websearch":"deny","skill":"deny","lsp":"deny","doom_loop":"deny","question":"deny","plan_enter":"deny","plan_exit":"deny"}';

export const AGENT_PRESETS: readonly AgentPreset[] = [
  {
    kind: "claude",
    label: "Claude Code",
    summary: "Anthropic's Claude Code through its ACP adapter.",
    agentId: "claude",
    name: "Claude Code",
    docs: "docs/agents/connect.md#claude-code",
    command: "claude-agent-acp",
    absoluteCommand: false,
    commandHelp: "The adapter on the daemon's PATH, or its absolute path.",
    install: "npm install -g @agentclientprotocol/claude-agent-acp@0.109.1",
    installNote:
      "Needs Node.js 22 or later with npm, which a native Claude Code install does not provide. Its sign-in is Claude Code's own, so Claude Code needs to be installed for it as well.",
    adapterFor: { command: "claude", label: "Claude Code" },
    fields: [{ key: "ANTHROPIC_API_KEY", label: "API key secret", help: SECRET_HELP, kind: "secret", required: false }],
    signIn: () => "claude /login",
    roles: ["builder", "reviewer"],
    launch: (command, values) => ({
      command,
      args: [],
      env: withOptional({}, "ANTHROPIC_API_KEY", secretOr(values.ANTHROPIC_API_KEY)),
    }),
  },
  {
    kind: "codex",
    label: "Codex",
    summary: "OpenAI's Codex through its ACP adapter.",
    agentId: "codex",
    name: "Codex",
    docs: "docs/agents/connect.md#codex",
    command: "codex-acp",
    absoluteCommand: false,
    commandHelp: "The adapter on the daemon's PATH, or its absolute path.",
    install: "npm install -g @agentclientprotocol/codex-acp@2.18.0 @openai/codex@0.180.0",
    fields: [
      {
        key: "CODEX_HOME",
        label: "Codex home",
        help: "A directory only Orrery's Codex uses, private to you, where Codex keeps its sign-in. Leave empty to use your own ~/.codex. To sign in from the app, give a new empty folder.",
        kind: "path",
        required: false,
        placeholder: "/home/you/.local/share/orrery-agents/codex-home",
      },
      {
        key: "CODEX_PATH",
        label: "Codex executable",
        help: "The absolute path to the Codex 0.180.0 executable the adapter runs (in @openai/codex-linux-x64, vendor/x86_64-unknown-linux-musl/bin/codex). Leave empty for the one the adapter finds. Needed to sign in from the app.",
        kind: "path",
        required: false,
        placeholder: "/path/to/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex",
      },
    ],
    signIn: (_command, values) =>
      values.CODEX_HOME?.trim() ? `CODEX_HOME=${shellWord(values.CODEX_HOME.trim())} codex login` : "codex login",
    deviceSignIn: {
      // Credentials in the home's auth.json, whatever another config layer says, so the only
      // sign-in Codex clears first is one the empty home cannot hold.
      args: ["-c", 'cli_auth_credentials_store="file"', "login", "--device-auth"],
      profile: { field: "CODEX_HOME", variable: "CODEX_HOME" },
      program: { field: "CODEX_PATH" },
      emptyProfile: true,
      origins: ["https://auth.openai.com"],
      verifiedSha256: {
        // @openai/codex-linux-x64@0.180.0, vendor/x86_64-unknown-linux-musl/bin/codex.
        "linux-x64": "046cfe6da4cb02263537141873d63f8a7b457062aabc4a47d99a08c37ccec51b",
      },
    },
    roles: ["builder", "reviewer"],
    launch: (command, values) => ({
      command,
      args: [],
      env: withOptional(
        withOptional({}, "CODEX_HOME", values.CODEX_HOME?.trim() || undefined),
        "CODEX_PATH",
        values.CODEX_PATH?.trim() || undefined,
      ),
    }),
  },
  {
    kind: "gemini",
    label: "Gemini CLI",
    summary: "Google's Gemini CLI in its ACP mode, with a Gemini home of its own.",
    agentId: "gemini",
    name: "Gemini CLI",
    docs: "docs/agents/connect.md#gemini-cli",
    command: "gemini",
    absoluteCommand: false,
    commandHelp: "Gemini CLI on the daemon's PATH, or its absolute path.",
    install: "npm install -g @google/gemini-cli@0.70.0",
    fields: [
      {
        key: "GEMINI_CLI_HOME",
        label: "Gemini home",
        help: "A directory only Orrery's Gemini uses, so nothing saved in your own ~/.gemini applies.",
        kind: "path",
        required: true,
        placeholder: "/home/you/.local/share/orrery-agents/gemini-home",
      },
      { key: "GEMINI_API_KEY", label: "API key secret", help: SECRET_HELP, kind: "secret", required: false },
    ],
    signIn: (command, values) =>
      `GEMINI_CLI_HOME=${word(values, "GEMINI_CLI_HOME", "<Gemini home>")} ${commandWord(command)}`,
    roles: ["builder", "reviewer"],
    launch: (command, values) => ({
      command,
      args: ["--acp"],
      env: withOptional(
        { GEMINI_CLI_HOME: values.GEMINI_CLI_HOME ?? "" },
        "GEMINI_API_KEY",
        secretOr(values.GEMINI_API_KEY),
      ),
    }),
  },
  {
    kind: "copilot",
    label: "GitHub Copilot CLI",
    summary: "Copilot CLI 1.0.114's own ACP server, from a pinned install and a profile of its own.",
    agentId: "copilot",
    name: "GitHub Copilot CLI",
    docs: "docs/agents/copilot-cli.md",
    command: "",
    absoluteCommand: true,
    commandHelp: "The absolute path to the pinned 1.0.114 executable. Orrery checks its SHA-256 before every session.",
    install:
      'PREFIX="$HOME/.local/share/orrery-agents/copilot-cli/1.0.114" && mkdir -p "$PREFIX" && cd "$PREFIX" && npm init -y >/dev/null && npm install --ignore-scripts @github/copilot-linux-x64@1.0.114',
    installNote:
      "On macOS arm64 install @github/copilot-darwin-arm64@1.0.114. On Windows x64 install @github/copilot-win32-x64@1.0.114 and follow the PowerShell sign-in steps in docs/agents/copilot-cli.md.",
    fields: [
      {
        key: "COPILOT_HOME",
        label: "Copilot profile",
        help: "A directory only Orrery's Copilot uses, writable by you alone.",
        kind: "path",
        required: true,
        placeholder: "/home/you/.local/share/orrery-agents/copilot-cli/profile",
      },
    ],
    signIn: (command, values) => {
      if (/^[a-z]:[\\/]/i.test(command.trim())) {
        const quote = (value: string) => "'" + value.trim().replace(/['\u2018-\u201b]/g, "$&$&") + "'";
        return `$env:COPILOT_HOME = ${quote(values.COPILOT_HOME || "<Copilot profile>")}; & ${quote(command)} --no-auto-update login`;
      }
      return `COPILOT_HOME=${word(values, "COPILOT_HOME", "<Copilot profile>")} ${commandWord(command)} login`;
    },
    deviceSignIn: {
      args: ["login", "--device-code"],
      profile: { field: "COPILOT_HOME", variable: "COPILOT_HOME" },
      origins: ["https://github.com"],
      verifiedSha256: {
        "win32-x64": "3a6bd0d2ec3db07d36009f732aa21afdfa0437003c59484198a794ea5a1a061d",
        "linux-x64": "990cc6cf4e171ef88b6e3c873f7b62c0dc044b223a7ace518ac284baf2578fc6",
        "darwin-arm64": "be83aa2f10d85e76063c33995382a33c5fa6893d48343a8a6c897a9e825f15c6",
      },
    },
    roles: ["builder", "reviewer"],
    caution: "Copilot's ACP server is a public preview. Linux x64, macOS arm64 and Windows x64 only.",
    launch: (command, values) => ({
      command,
      args: ["--acp", "--stdio", "--no-auto-update", "--disable-builtin-mcps", "--no-ask-user"],
      env: { COPILOT_HOME: values.COPILOT_HOME ?? "", COPILOT_AUTO_UPDATE: "false", COPILOT_ALLOW_ALL: "false" },
    }),
  },
  {
    kind: "cline",
    label: "Cline",
    summary: "Cline CLI 3.0.75's own ACP server, from a pinned install and a config directory of its own.",
    agentId: "cline",
    name: "Cline CLI",
    docs: "docs/agents/cline.md",
    command: "",
    absoluteCommand: true,
    commandHelp:
      "The absolute path to the pinned 3.0.75 platform binary. Orrery checks its SHA-256 before every start.",
    install: "npm install --prefix /opt/orrery-providers/cline/3.0.75 --ignore-scripts @cline/cli-linux-x64@3.0.75",
    installNote: "Or @cline/cli-darwin-arm64, @cline/cli-windows-x64 for your platform.",
    fields: [
      {
        key: "config",
        label: "Cline config directory",
        help: "A directory only Orrery's Cline uses, outside the workspace. Cline keeps its sign-in there.",
        kind: "path",
        required: true,
        placeholder: "/opt/orrery-providers/cline/profile",
      },
    ],
    signIn: (command, values) =>
      `${commandWord(command)} auth --config ${word(values, "config", "<config directory>")}`,
    roles: ["builder", "reviewer"],
    launch: (command, values) => ({
      command,
      args: ["--acp", "--config", values.config ?? ""],
      env: { CLINE_SESSION_BACKEND_MODE: "local", CLINE_NO_AUTO_UPDATE: "1" },
    }),
  },
  {
    kind: "opencode",
    label: "OpenCode",
    summary: "OpenCode 1.19.4 (opencode acp) in an isolated profile Orrery inspects.",
    agentId: "opencode",
    name: "OpenCode 1.19.4",
    docs: "docs/agent-support.md#opencode-1194",
    command: "",
    absoluteCommand: true,
    commandHelp: "The absolute path to the verified 1.19.4 binary in the profile, never the npm wrapper.",
    fields: [
      {
        key: "profileRoot",
        label: "Profile root",
        help: "The isolated profile from the setup steps: its home, XDG directories and opencode.isolated.json live under it.",
        kind: "path",
        required: true,
        placeholder: "/home/you/.local/share/orrery-agents/opencode",
      },
    ],
    signIn: (command, values) => {
      const root = values.profileRoot?.trim();
      const at = (path: string) => (root ? shellWord(`${root}/${path}`) : `<profile root>/${path}`);
      return [
        `env HOME=${at("home")} XDG_CONFIG_HOME=${at("xdg/config")} XDG_DATA_HOME=${at("xdg/data")}`,
        `XDG_STATE_HOME=${at("xdg/state")} XDG_CACHE_HOME=${at("xdg/cache")}`,
        `OPENCODE_CONFIG=${at("opencode.isolated.json")} OPENCODE_DISABLE_PROJECT_CONFIG=1 ${commandWord(command)} auth login`,
      ].join(" ");
    },
    roles: ["builder"],
    caution:
      "The profile is prepared by hand first, following the setup steps: Orrery refuses a launch whose profile it cannot vouch for. Linux x64 and macOS arm64 only.",
    launch: (command, values) => {
      const root = values.profileRoot ?? "";
      return {
        command,
        args: ["acp", "--hostname", "127.0.0.1", "--port", "0", "--pure", "--log-level", "WARN"],
        env: {
          HOME: `${root}/home`,
          XDG_CONFIG_HOME: `${root}/xdg/config`,
          XDG_DATA_HOME: `${root}/xdg/data`,
          XDG_STATE_HOME: `${root}/xdg/state`,
          XDG_CACHE_HOME: `${root}/xdg/cache`,
          OPENCODE_CONFIG: `${root}/opencode.isolated.json`,
          OPENCODE_CONFIG_DIR: "",
          OPENCODE_CONFIG_CONTENT: "",
          OPENCODE_DISABLE_PROJECT_CONFIG: "1",
          OPENCODE_DISABLE_AUTOUPDATE: "1",
          OPENCODE_PURE: "1",
          OPENCODE_PERMISSION,
          ANTHROPIC_API_KEY: "",
          OPENAI_API_KEY: "",
          OPENCODE_API_KEY: "",
        },
        permissions: {
          rules: [
            { match: { kind: "think", titlePattern: "^task$" }, decision: "deny" },
            { match: { kind: "fetch" }, decision: "deny" },
          ],
        },
      };
    },
  },
  {
    kind: "pi",
    label: "pi",
    summary: "The pi coding agent through pi-acp, with an agent directory of its own.",
    agentId: "pi",
    name: "pi",
    docs: "docs/agents/connect.md#pi",
    command: "pi-acp",
    absoluteCommand: false,
    commandHelp: "pi-acp on the daemon's PATH, or its absolute path.",
    install: "npm install -g pi-acp@0.0.35 @earendil-works/pi-coding-agent@1.6.0",
    fields: [
      {
        key: "PI_CODING_AGENT_DIR",
        label: "pi agent directory",
        help: "A directory only Orrery's pi uses, so your own ~/.pi/agent does not apply.",
        kind: "path",
        required: true,
        placeholder: "/home/you/.local/share/orrery-agents/pi-agent",
      },
      {
        key: "PI_ACP_PI_COMMAND",
        label: "pi executable",
        help: "The absolute path to pi, so pi-acp does not start whichever pi is first on PATH.",
        kind: "path",
        required: true,
        placeholder: "/usr/local/bin/pi",
      },
    ],
    signIn: (_command, values) =>
      `PI_CODING_AGENT_DIR=${word(values, "PI_CODING_AGENT_DIR", "<pi agent directory>")} ${word(values, "PI_ACP_PI_COMMAND", "pi")}`,
    roles: ["builder"],
    caution:
      "pi runs every tool call without asking Orrery, so Orrery's rules and protected files do not apply. Run it only inside an operating-system sandbox.",
    launch: (command, values) => ({
      command,
      args: [],
      env: { PI_CODING_AGENT_DIR: values.PI_CODING_AGENT_DIR ?? "", PI_ACP_PI_COMMAND: values.PI_ACP_PI_COMMAND ?? "" },
    }),
  },
  {
    kind: "custom",
    label: "Another command",
    summary: "Any agent that speaks ACP over stdio.",
    agentId: "agent",
    name: "",
    docs: "docs/agents/connect.md#another-command",
    command: "",
    absoluteCommand: false,
    commandHelp: "The executable, on the daemon's PATH or by absolute path.",
    fields: [
      {
        key: "args",
        label: "Arguments",
        help: "Separated by spaces. Edit them one by one in Settings if one contains a space.",
        kind: "text",
        required: false,
      },
    ],
    roles: [],
    launch: (command, values) => ({
      command,
      args: (values.args ?? "").split(/\s+/).filter((word) => word !== ""),
      env: {},
    }),
  },
];

export function agentPreset(kind: AgentPresetKind): AgentPreset {
  return AGENT_PRESETS.find((preset) => preset.kind === kind)!;
}

/** The choices a person makes beyond the preset. */
export interface AgentConnectChoices {
  id: string;
  name?: string;
  command: string;
  values: Readonly<Record<string, string>>;
  roles: readonly string[];
  defaultModel?: string;
}

/**
 * The `agents:` entry for these choices: what a correct hand edit writes, and only that. Defaults
 * (`hostId: local`, `type: acp`, `sessionMode`, the #140 policy) are left out so they stay
 * defaults; an empty `args` or `env` is left out as well.
 */
export function agentEntry(preset: AgentPreset, choices: AgentConnectChoices): Record<string, unknown> {
  const launch = preset.launch(choices.command.trim(), trimmed(choices.values));
  const entry: Record<string, unknown> = { id: choices.id.trim() };
  const name = choices.name?.trim();
  if (name) entry.name = name;
  entry.command = launch.command;
  if (launch.args.length) entry.args = launch.args;
  if (Object.keys(launch.env).length) entry.env = launch.env;
  if (choices.roles.length) entry.roles = [...choices.roles];
  const model = choices.defaultModel?.trim();
  if (model) entry.defaultModel = model;
  if (launch.permissions) entry.permissions = launch.permissions;
  return entry;
}

function trimmed(values: Readonly<Record<string, string>>): Record<string, string> {
  return Object.fromEntries(Object.entries(values).map(([key, value]) => [key, value.trim()]));
}

const AGENT_ID = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

/** What is wrong with these choices before anything is written, one sentence each. */
export function agentChoiceProblems(
  preset: AgentPreset,
  choices: AgentConnectChoices,
  takenIds: readonly string[],
): string[] {
  const problems: string[] = [];
  const id = choices.id.trim();
  if (!AGENT_ID.test(id)) problems.push("Give the agent an id: letters, digits, dots, dashes or underscores.");
  else if (takenIds.includes(id)) problems.push(`An agent called ${id} is already configured. Choose another id.`);
  const command = choices.command.trim();
  if (command === "")
    problems.push(preset.absoluteCommand ? "Give the absolute path to the executable." : "Give the command.");
  else if (preset.absoluteCommand && !absolute(command))
    problems.push("The command must be an absolute path to the pinned executable.");
  for (const field of preset.fields) {
    const value = choices.values[field.key]?.trim() ?? "";
    if (field.required && value === "") problems.push(`${field.label} is needed.`);
    else if (value !== "" && field.kind === "path" && !absolute(value))
      problems.push(`${field.label} must be an absolute path.`);
    else if (value !== "" && field.kind === "secret" && !/^[A-Za-z0-9._-]{1,128}$/.test(value))
      problems.push(`${field.label} must be a secret's id, not a key.`);
  }
  return problems;
}

/**
 * What is missing before the app can run `preset`'s own sign-in, beyond what saving needs: a
 * field that is optional for the launch (Codex's home and executable) is needed to sign in from
 * the app, since main runs only a named, pinned executable and writes only to a named profile.
 */
export function deviceSignInProblems(preset: AgentPreset, values: Readonly<Record<string, string>>): string[] {
  const device = preset.deviceSignIn;
  if (!device) return [];
  const keys = [device.program?.field, device.profile.field].filter((key): key is string => key !== undefined);
  return preset.fields
    .filter((field) => keys.includes(field.key) && !field.required && !values[field.key]?.trim())
    .map((field) => `${field.label} is needed to sign in from the app.`);
}

function absolute(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\");
}

/** What a local look for the command found (`agentConnect.detect`). */
export type AgentCommandLookup =
  { state: "found"; path: string } | { state: "missing" | "unavailable" | "architecture" };
