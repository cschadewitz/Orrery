# Connect an agent

The Agents surface's **Connect an agent** (also in the command palette, and beside "Add agents
entry" in Settings' form) adds an agent in four steps: choose it, check that its command is
installed and sign it in, pick its roles and an optional default model, then save and
test. It writes the same `agents:` entry you would write by hand, through Settings' own validate,
save and apply, restarts the daemon when the change needs it, and runs **Test connection**.
Cancelling before the last step writes nothing.

The app installs nothing. It shows the install and sign-in commands below for you to run in a
terminal, and looks for a preset's command where the daemon runs, without running it (`agents.detect`,
#1370). The daemon looks only for presets and configured agents, never a path the app names, so
an edited command, or any command against a daemon older than that, is looked for on the
computer running the app, and the line says where it looked. Test connection is still
the check that counts: finding the file says nothing about whether the agent starts.

GitHub Copilot CLI can also be signed in from the app (#1372). **Sign in to GitHub Copilot CLI**
runs its own device-code sign-in on this computer, `<command> login --device-code` with the
profile's `COPILOT_HOME`, and only for the pinned build Orrery verified (the SHA-256 it checks
before every session); any other executable is not run. Before anything runs, the app asks in
its own dialog, naming the exact executable and arguments. After you confirm, it copies that
executable into a private folder of its own, checks that the copy still hashes to the pinned
build, and runs only the copy, which it removes afterwards; a file changed in the meantime is
refused. The sign-in writes your account to the Copilot profile, so the dialog names that
folder too, and the app signs in only to a profile that is private to you: a plain absolute path
with no link on it, every folder on the way yours or root's and closed to other users, and the
profile itself an existing folder of yours with no access for anyone else. The app creates no
folder for it: make it yourself first (`mkdir -m 700 <profile>`). Right before Copilot starts,
the app checks the profile again, and it must still be the folder you confirmed. Copilot is
given that path and no other. For any other profile, run the sign-in yourself. The panel shows the code to enter and **Open sign-in page**, which opens the agent's
page (only one on `github.com`, or `auth.openai.com` for Codex) in your browser, and says when the agent reports it is signed
in. **Cancel sign-in**, leaving the step, closing the panel or a 15-minute timeout stops the
sign-in's whole process group, and nothing it prints from then on is shown. The agent keeps its
credential where it always does; the app stores and sends none, and keeps none of what the agent
prints. On Windows x64, [sign in to Copilot in PowerShell](copilot-cli.md#windows-x64) instead.

Codex is signed in the same way, with `codex login --device-auth`, on Linux x64 only. Its
adapter, `codex-acp`, is not what signs in: the Codex it runs is. So the in-app sign-in needs the
two optional Codex fields: **Codex executable**, the absolute path to the Codex 0.180.0 binary
(`@openai/codex-linux-x64`'s `vendor/x86_64-unknown-linux-musl/bin/codex`), which must hash to
the image Orrery attests before every Codex session (`CODEX_HOOK_VERIFIED_PAIRS`), and **Codex
home**, an existing private folder only Orrery's Codex uses, checked exactly as the Copilot
profile is, and also empty. Codex's `login` signs out whatever the home holds before it starts,
so a cancelled or failed sign-in would sign out an existing one: the app signs in only to a new
empty folder, checked empty before the dialog and again right before Codex starts, and keeps the
credential in that folder's `auth.json` (`-c cli_auth_credentials_store="file"`) whatever another
Codex configuration says. To replace an existing sign-in, run `codex login` yourself. The app writes both into the agent's `env` (`CODEX_PATH`, `CODEX_HOME`), so the
Codex that signed in, with the account it saved, is the one the adapter runs. Without them,
Codex uses your own `~/.codex` and you sign it in yourself with `codex login`. ChatGPT may ask
you to allow device code sign-in in its security settings first.

The other agents are signed in by running their sign-in command yourself, since Orrery has no
verified build of them to run, or (Claude Code) never signs them in.

Each choice is the documented launch profile, listed here. `packages/app/src/agent-presets.ts`
holds the same values, and `packages/app/test/agent-presets-docs.test.ts` fails if the two differ
or if a pinned version here differs from the one the agent's acceptance workflow runs.

| Agent | Command and arguments | Install | Sign-in | Profile |
| --- | --- | --- | --- | --- |
| Claude Code | `claude-agent-acp` | `npm install -g @agentclientprotocol/claude-agent-acp@0.109.1` | `claude /login` | [below](#claude-code) |
| Codex | `codex-acp` | `npm install -g @agentclientprotocol/codex-acp@2.18.0 @openai/codex@0.180.0` | `codex login` | [below](#codex) |
| Gemini CLI | `gemini --acp` | `npm install -g @google/gemini-cli@0.70.0` | `GEMINI_CLI_HOME=<Gemini home> <command>` | [below](#gemini-cli) |
| GitHub Copilot CLI | absolute path, `--acp --stdio --no-auto-update --disable-builtin-mcps --no-ask-user` | `PREFIX="$HOME/.local/share/orrery-agents/copilot-cli/1.0.114" && mkdir -p "$PREFIX" && cd "$PREFIX" && npm init -y >/dev/null && npm install --ignore-scripts @github/copilot-linux-x64@1.0.114` | `COPILOT_HOME=<Copilot profile> <command> login` | [copilot-cli.md](copilot-cli.md) |
| Cline | absolute path, `--acp --config <config directory>` | `npm install --prefix /opt/orrery-providers/cline/3.0.75 --ignore-scripts @cline/cli-linux-x64@3.0.75` | `<command> auth --config <config directory>` | [cline.md](cline.md) |
| OpenCode | absolute path, `acp --hostname 127.0.0.1 --port 0 --pure --log-level WARN` | the [setup steps](../preparation/opencode-acp-710/setup-preflight.md) (a verified binary, not one command) | `env HOME=<profile root>/home XDG_CONFIG_HOME=<profile root>/xdg/config XDG_DATA_HOME=<profile root>/xdg/data XDG_STATE_HOME=<profile root>/xdg/state XDG_CACHE_HOME=<profile root>/xdg/cache OPENCODE_CONFIG=<profile root>/opencode.isolated.json OPENCODE_DISABLE_PROJECT_CONFIG=1 <command> auth login` | [agent-support.md](../agent-support.md#opencode-1194) |
| pi | `pi-acp` | `npm install -g pi-acp@0.0.35 @earendil-works/pi-coding-agent@1.6.0` | `PI_CODING_AGENT_DIR=<pi agent directory> pi` | [below](#pi) |

Where a profile takes a secret (an API key), the app writes a [secret reference](../WORKFLOWS.md#secret-references)
with the id you give, never a key. Test connection cannot deliver secrets (#336), so an agent
that uses one is saved but reported as not tested; its first run is its test.

## Choose models for a connected agent

On the agent's card, open **Models** and select **Refresh models**. This starts a session
without sending a prompt. Check the models to offer in Guided Launch, or enter a model ID
and select **Add model**. Choose a default or leave **Agent chooses** selected.

**Save models** validates and applies the changes through Settings. Restart the daemon if
Settings asks you to. Refreshing alone never saves changes. If the agent returns no models
or the refresh fails, your choices and manual entries stay in the panel.

## Claude Code

The ACP adapter, `@agentclientprotocol/claude-agent-acp`. Its sign-in is Claude Code's own
(`claude /login`, so Claude Code needs to be installed for it as well), or an
`ANTHROPIC_API_KEY` secret reference. What Orrery checks is in
[agent-hook-coverage.md](../agent-hook-coverage.md#claude-agentclientprotocolclaude-agent-acp-01091).

```yaml
  - id: claude
    name: Claude Code
    command: claude-agent-acp
    roles: [builder, reviewer]
```

## Codex

The ACP adapter, `@agentclientprotocol/codex-acp`, with the Codex it was verified with. Sign in
with `codex login`, or from the app with a Codex home and executable of its own
([above](#connect-an-agent)), which add `CODEX_HOME` and `CODEX_PATH` to `env`.

```yaml
  - id: codex
    name: Codex
    command: codex-acp
    roles: [builder, reviewer]
```

## Gemini CLI

Gemini CLI's own ACP mode, with a Gemini home of its own
([agent-hook-coverage.md](../agent-hook-coverage.md#gemini-cli-googlegemini-cli-0700)). Sign in by
starting it once in a terminal with that home, or give an API key as a secret reference.

```yaml
  - id: gemini
    name: Gemini CLI
    command: gemini
    args: [--acp]
    env:
      GEMINI_CLI_HOME: /path/to/an/orrery-only/gemini-home
    roles: [builder, reviewer]
```

## pi

`pi-acp` with the pi it starts pinned, and an agent directory of its own
([agent-hook-coverage.md](../agent-hook-coverage.md#pi-pi-acp-0035-with-earendil-workspi-coding-agent-160)).
**pi runs every tool call without asking Orrery: run it only inside an operating-system sandbox.**
Sign in by starting pi once with that agent directory.

```yaml
  - id: pi
    name: pi
    command: pi-acp
    env:
      PI_CODING_AGENT_DIR: /path/to/an/orrery-only/pi-agent
      PI_ACP_PI_COMMAND: /path/to/pi
    roles: [builder]
```

## Another command

Any agent that speaks ACP over stdio: its command and its arguments, separated by spaces. An
argument that contains a space, environment variables and everything else about an agent are
edited in Config.
