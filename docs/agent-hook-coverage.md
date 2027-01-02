# What Orrery's pre-tool hook covers, per agent

`nativeToolHook: experimental` (see [WORKFLOWS.md](WORKFLOWS.md#calls-the-agent-does-not-ask-about))
puts Orrery's permission policy in front of every tool call an agent hooks, not only the calls
the agent asks about (#704, #705). This page lists, per agent and pinned version, which calls
the hook sees, how the agent treats each answer and failure, and what stays outside. For an
agent Orrery installs no hook in, it lists which calls reach Orrery as permission requests and
which the agent runs on its own. Every entry says how it is known:

- **installed**: observed on the real agent by Orrery's acceptance tests, which run unattended in
  CI against a scripted stand-in for the model (`claude-hook-acceptance.yml`,
  `codex-hook-acceptance.yml`, `gemini-acp-acceptance.yml`, `pi-acp-acceptance.yml`);
- **source**: read in the agent's source at the pinned version, not exercised;
- **unknown**: not established, and treated as not covered.

An agent, version or platform not listed here is refused while `nativeToolHook: experimental`.

**The hook is experimental and not guard-qualified.** "installed" below is diagnostic
evidence from acceptance runs with a scripted model, at the pinned versions: it shows how the
agent treats each answer, not that the hook holds against an agent trying to avoid it. The
checks that admit a session (adapter, runtime image, and for Codex the hook's trust and a
probe call) run once when it opens; nothing re-checks them during the session, so they are not
evidence that the hook is still run later. No agent is execution-guard certified (#706), and
the support matrix (`tools/guard-qualification/support-matrix.json`) gives every agent tier
`none`.

Support levels, lowest first: **source reviewed**; **connectivity tested** (an Orrery session
opens, streams, is cancelled and closes on the installed agent); **approval tested** (on the
installed agent, an Orrery allow runs once and asks again, a deny or a cancelled ask does not
run, and the calls that never ask are listed); **execution-guard certified** (the #706
acceptance suite passes; none yet).

## Coverage tiers

| Agent (pinned) | Tier | In short | User `tool.pre` hooks see (#1939, experimental) |
| --- | --- | --- | --- |
| Claude Code through the Claude Agent SDK (`driver: claude-agent-sdk`, experimental and off by default, no support tier), Linux x64 | **Fail-closed, in process** | Orrery's hook is a `PreToolUse` callback in the daemon for every call, MCP and subagent calls included; a failure while deciding denies, and `onFailure: "block"` is required of Claude Code. With `nativeToolHook: experimental` Orrery hashes the `claude` it started and refuses one not pinned for the SDK and Claude Code version (0.3.358 with 2.1.358). See [docs/agents/claude-agent-sdk.md](agents/claude-agent-sdk.md). | Routed: `agent-builtin` and `orrery-mcp-relay`, in the `PreToolUse` callback, and Claude's asks in `canUseTool`. Absent: `agent-mcp` (`strictMcpConfig`), `orrery-file-gate`, `provider-hosted` (denied before any hook). Not routed: `orrery-tools`, `state-only`, `user-question`, so `coverage: required` refuses the session. |
| Claude ACP adapter 0.109.1 running Claude Code 2.1.330 (the image the session's runtime process runs), Linux x64 | **Fail-closed** | Every built-in tool and MCP tool is hooked; a hook that cannot start, crashes, times out or answers garbage blocks. Orrery's `ask` reaches Orrery as a permission request. | Routed: `orrery-file-gate`, `orrery-mcp-relay`. Calls that reach Orrery as a permission request are shown too, but calls the native hook lets through without asking Orrery are not, so `agent-builtin`, `agent-mcp`, `state-only`, `user-question`, `provider-hosted` (and `orrery-tools` when memory tools are offered) are not routed; `coverage: required` refuses the session. |
| Codex ACP adapter 2.18.0 running Codex 0.180.0 (the image the process the adapter started runs), Linux x64 | **Deny-enforced, opened only after a probe** | Shell, patches, MCP tools and image reads are hooked; Orrery's deny and ask both block. Codex lets a call through when its hook runner fails, so Orrery checks the hook is trusted and blocks before the session opens. Typed stdin and hosted search are outside. | As the Claude ACP adapter; `coverage: required` refuses the session. |
| Gemini CLI 0.70.0 (`gemini --acp`), Linux | **No hook; approval tested** | `nativeToolHook: experimental` is refused. Shell calls and edits ask Orrery, answered with Gemini's one-time option. The read-only tools the suite ran (`list_directory`, `glob`, `read_file`), Gemini's own session and saved grants, and YOLO in a trusted workspace ran without asking Orrery; other routes are listed as unverified. | As the Claude ACP adapter: asks that reach Orrery (shell calls, edits), the file gate and the relay; the read-only tools Gemini runs on its own are not seen; `coverage: required` refuses the session. |
| pi 1.6.0 through `pi-acp` 0.0.35, Linux | **No hook; connectivity tested; outside Orrery policy** | `nativeToolHook: experimental` is refused. pi runs every tool call without asking Orrery, so Orrery's rules and protected files do not apply. A pi extension's own dialogs reach Orrery, but they are not Orrery tool approvals. **Requires an OS sandbox.** | None of pi's own calls: pi asks Orrery nothing; `coverage: required` refuses the session. |

User hooks (`hooks:` in the configuration, experimental flag `hooks`, [Hooks](hooks.md)) are a separate layer from the native hook above: they run in the daemon after Orrery's own decision, only when it did not deny, and only make it stricter. On the Codex app-server driver they see every ask Codex sends (each effect of a multi-effect ask, and command steps); Codex runs what its sandbox policy allows without asking, so no class is routed for every call there, its Orrery tools are offered unless the session is read-only, and `coverage: required` refuses that route too. A `permission.request` hook is not asked about the single combined ask Codex's multi-effect request becomes.

The user-hook column names classes of tool call (`TOOL_CALL_CLASSES` in `packages/agents/src/tool-hooks.ts`): `agent-builtin` (the agent's own tools, subagents' calls included), `agent-mcp` (MCP servers the agent calls itself), `orrery-mcp-relay` (servers Orrery runs and relays), `orrery-file-gate` (ACP `fs/*` reads and writes), `orrery-tools` (Orrery's memory tools, the Claude route's step and read tools, the Codex app-server's Orrery tools), `state-only` (`TodoWrite`, `StructuredOutput`, plan updates), `user-question` (`AskUserQuestion`) and `provider-hosted` (hosted search). `toolHookCoverage` marks each, from the session's configuration, `routed` (every call the policy does not deny is shown to `tool.pre`), `not-routed`, or `absent` (proven not to run); a class not proven either way is `not-routed`. `coverage: required` admits a session only when no class is `not-routed`, and its refusal names the hook and each such class. No route meets that today.

## Claude (`@agentclientprotocol/claude-agent-acp` 0.109.1)

| What | Behaviour | Known by |
| --- | --- | --- |
| Calls hooked | Every tool call (`matcher: "*"`), including ones Claude remembers as allowed | installed |
| Orrery allow | Exit 0, no output: Claude's own check runs | installed |
| Orrery ask | `permissionDecision: "ask"`: Claude sends `session/request_permission` to Orrery | installed |
| Orrery deny | `permissionDecision: "deny"`: nothing runs | installed |
| Hook cannot start, exits 1 or 3, times out, prints JSON Claude cannot validate | Blocked (`onFailure: "block"`) | installed |
| Hook exits 0 printing non-JSON | Claude lets the call through. Orrery's program cannot do this (its output guard turns stray stdout into exit 2) | installed |
| MCP servers | Orrery runs them and serves them over the ACP connection; Claude Code gets a name and an id, never a command or environment, and a server starts only after the session is admitted. Their tools are hooked as `mcp__<server>__<tool>`, and Orrery checks each request again when it relays it: a tool call only in the live turn and as Orrery's rules decide it then, other than listing nothing else is relayed, and each request and start has a deadline. Allowed, the call reaches the server; denied, it never does | installed (relay checks unit-tested) |
| Adapter runs another Claude Code (`CLAUDE_CODE_EXECUTABLE`) | Refused before any work: a session-start hook records its own process, Orrery checks that process is under the agent it started and hashes the image it runs, accepting only the digest pinned for the adapter (`CLAUDE_HOOK_VERIFIED_PAIRS`). Nothing it records is executed | installed (2.1.329 refused) |
| Permission mode (outside the hook) | Orrery switches a recognized Claude session to `default` (Manual) when it opens, new or loaded (#1190), and again before each prompt, and refuses its own requests to switch it away. The adapter otherwise starts in `auto`, where Claude Code settles calls itself and an unhooked session never asks Orrery; a checkout can also start it in `acceptEdits` or `bypassPermissions`. Manual is not a guarantee that every call reaches Orrery: Claude's native rules still settle calls, and the mode is not watched during a turn. The rows above are what the hook guarantees | installed (new and loaded sessions) |
| Outside the hook | What a shell command touches beyond its own text; Orrery's protected-path rules and Claude's sandbox still apply | by design |

## Claude through the Claude Agent SDK (`driver: claude-agent-sdk`, SDK 0.3.358, Claude Code 2.1.358)

Experimental in 0.9.0 and off by default: an agent with this driver is refused until the owner
turns on `experimental: { claude-agent-sdk: true }` (#1132). The integration is not officially
approved by Anthropic and is used at your own risk, and it has no formal support tier. The
support matrix holds no scoped claim for it now: the scoped A claim (#1128) was withdrawn when the
pinned Claude Code moved on (now 2.1.358), until a signed run covers that version. The last signed
receipt is a historical result for one tested build: Orrery build `c173031a18a1817491e8f0fe9074b114c7a6c80b` and its bundled session
factory, with Claude Code 2.1.340 through SDK 0.3.340, on Linux x64 on the daemon's own computer,
and with `nativeToolHook: experimental` (signed run 49951665968). It is not a qualification of
current or released builds, and not a general fail-closed guarantee.
Setup and limits: [agents/claude-agent-sdk.md](agents/claude-agent-sdk.md). Acceptance:
`packages/cli/test/claude-sdk-acceptance-1120.test.ts`, run by `claude-sdk-acceptance.yml`.

The rows below are the session on the daemon's own computer, where they were observed. On an
SSH host (#1130) the same in-process hook, `canUseTool` and MCP relay run in the daemon, but the
pinned-image check does not: the session factory refuses `nativeToolHook: experimental` there,
so the "Which Claude Code runs" row is local only.

| What | Behaviour | Known by |
| --- | --- | --- |
| Calls hooked | Every tool call, MCP tools and a subagent's calls included: Orrery's hook is a `PreToolUse` callback in the daemon, not a program per call | installed |
| Orrery allow | No decision: Claude's own check runs, and if Claude asks, Orrery answers yes for that one call, never remembered | installed |
| Orrery ask | `permissionDecision: "ask"`: Claude asks Orrery through `canUseTool`, and the run's answerer decides | installed |
| Orrery deny | `permissionDecision: "deny"`: nothing runs, and Claude is told why | installed |
| Hook fails while deciding | An explicit deny; the hook is installed with `onFailure: "block"`, which a Claude Code without it refuses before the session opens | installed (refusal unit-tested) |
| Outside the workspace | A call the rules allow outside the workspace (and `additionalDirectories`), or one that does not say where it runs, is asked about, and only a person can allow it | installed |
| Glob and Grep | Denied: a search can reach a protected folder below where it starts. Claude Code 2.1.358 has no Grep tool and refuses it before any hook runs | installed |
| MCP servers | Orrery runs them in process and serves them to Claude Code by name; a server starts only after the session is admitted, and a call reaches it only with the grant `canUseTool` gave that call | installed (relay checks unit-tested) |
| Which Claude Code runs (local only) | With `nativeToolHook: experimental`, the `claude` file must be the pinned image, Orrery runs its own read-only copy of those bytes, and the running process's image is checked again before any work | installed (another image of the same version refused) |
| Outside the hook | What a shell command touches beyond its own text. With `claudeCode.sandbox` on, Claude Code's OS sandbox bounds it with the rules Orrery sets per agent (#1136): writes only in the workspace and the agent's `writePaths`, never Orrery's protected paths; network only to `allowedDomains`, every other host refused unasked when there is no judge and nobody to ask, or the session has role subagents (strict allowlist). Claude Code keeps an allowed host for its whole session, so a host is allowed for that Claude Code process only: by the judge's `networkHosts` kind where a judged rule covers it, otherwise by a person on an "Allow for this Claude session" card. Each grant is rechecked against the policy at every call, ask and prompt and every 2 s in a turn; once it no longer holds (for a person's, a typed `deny` now names the host) Orrery kills Claude Code and resumes the transcript in a new one (#1150). Without the sandbox, only Orrery's protected-path rules on the command's own text apply | installed on Linux (sandbox rules); by design without the sandbox |

## Codex (`@agentclientprotocol/codex-acp` 2.18.0, Codex 0.180.0)

Orrery hands Codex its hook through `CODEX_CONFIG`, which the adapter passes to Codex as session
flags, with Codex's trust for it recorded beside it (`hooks.state`), so nothing is written to
the user's Codex config. Codex runs the hook as `<login shell> -c <command>`, where the login
shell is the account's in the user database (not `$SHELL`), in Codex's own environment with
its `codex-path` directory put first on `PATH`; the acceptance suite records both from the hook
shell itself.

The acceptance suite starts the adapter in its full-access mode (`INITIAL_AGENT_MODE`), with
no sandbox and no asks of Codex's own, so that each row below is the hook's doing alone. The
adapter's default mode adds Codex's workspace sandbox and its own reviewer on top; neither
replaces the hook, which runs before them.

| What | Behaviour | Known by |
| --- | --- | --- |
| Shell (`exec_command`) | Hooked, as `tool_name: "Bash"` with the command | installed |
| Patches (`apply_patch`) | Hooked, with the patch text; Orrery reads the file headers as Codex does | installed |
| MCP tools | Hooked, as `mcp__<server>__<tool>` | installed |
| `view_image` | Hooked, with the path | installed (manually) |
| Text typed into a running command (`write_stdin`) | **Not hooked**: a command Orrery allowed can be fed further input unseen | installed |
| Hosted web search | Runs at the model provider, not hooked; Orrery turns it off (`web_search: "disabled"`) | installed |
| Orrery allow | Exit 0, no output: Codex's approval and sandbox still apply | installed |
| Orrery deny, Orrery ask | Exit 2 with the reason on stderr: blocked. Codex's own `ask` answer lets the call run, so Orrery never sends it | installed |
| Hook exits 1, exits 2 with nothing on stderr, prints output Codex cannot read, times out (Orrery sets 30 s) | **Codex lets the call through.** Orrery's program answers only with exit 0, or exit 2 and a reason, including when it fails | installed (exit codes), source (timeout) |
| Hook not trusted (hash changed, config turned it off) | Not run, so not blocking. Orrery asks the adapter (`_codex/hooks/list`) at session start and refuses unless Orrery's hook is listed trusted and enabled | installed |
| The shell cannot run the hook, or runs something else | Codex lets calls through. Orrery runs the hook's command once the same way at session start, on a call it must block with a fresh nonce, and refuses unless it exits 2 **and** writes the receipt the hook signs for that nonce with a key only the session's context file holds. Another program that exits 2, or echoes the call back, has no receipt. The receipt shows possession of that context and a block for that call, not which program answered: a process under the same OS account could read the file too. The probe's deadline refuses the session even if something the command started keeps its streams open. The probe runs in Codex's hook shell and the environment read off the Codex process (both checked against the real Codex), and its refusal names how it ended | unit-tested; installed (shell and environment) |
| Agent's own `CODEX_CONFIG` sets hooks | Refused: Orrery does not reorder somebody else's hooks | installed |
| Adapter runs another Codex (`CODEX_PATH`) | Refused before the session is created: Orrery finds the Codex app-server among the agent's own processes and hashes the image it runs, accepting only the digest pinned for the adapter (`CODEX_HOOK_VERIFIED_PAIRS`). Nothing it finds is executed | installed (0.170.0 refused) |

### On the Codex app-server driver (#1161, developer and test only)

The same hook, with the same command, fail-closed line, trust hash, probe and context file, also
goes into a Codex that Orrery starts itself as `codex app-server` (`driver: codex-app-server`). There is no adapter
there, so Orrery installs it through its own `-c` session flags (with `hooks.state` trust and
`web_search = "disabled"`), placed after the agent's own arguments. Before a thread starts or
resumes on each app-server process it starts, Orrery checks the following, and refuses the
session if any fails:

- the app-server's `hooks/list` must show exactly Orrery's hook in every directory it lists,
  trusted and enabled;
- no other hook may be enabled;
- the effective `web_search` must be `disabled`;
- the fail-closed line and the probe must pass, run in the environment of that very process
  (Orrery's own child, its image already attested, #1162).

The driver does **not** fix the hook route's known weakness: Codex's own hook runner still lets a
call through when a hook fails to run, as in the table above, and the fail-closed line narrows
that in the same way. No tier or scoped claim changes.

**This hook route is developer and test evidence only.** In 0.9.0 the driver opens only on the
daemon's own computer, and only after the owner turns on `experimental: { codex-app-server: true }`
([the driver guide](agents/codex-app-server.md)). Even then, the agent schema refuses
`nativeToolHook: experimental` or `on` together with `driver: codex-app-server`, so no supported
session runs Orrery's native hook on this driver; only tests reach it (#1165).

What a supported session does use is Codex's own approval asks, which are a different route from
Orrery's native hook: Codex sends an ask before a call it is configured to ask about, and Orrery
answers it through the agent's policy. The driver's MCP tool calls are decided this way (#1163):
Codex asks about every one, and Orrery answers each as `<server>: <tool>`. The next section is the
evidence for these asks.

### Evidence for the Codex app-server driver's asks (#1165)

[`codex-app-server-acceptance.yml`](../.github/workflows/codex-app-server-acceptance.yml) runs
the pinned Codex 0.180.0 as `codex app-server`, in sessions opened with the factory's options for
the driver and with Codex's native protections as the driver sets them (`on-request`, reviewer
`user`, `workspace-write`, every MCP call asked). These are Codex's approval asks, not Orrery's
native hook. Rows marked *developer/test only* cover a setup that 0.9.0 does not support: they
record what the code does, not something an owner can turn on. It never gives an approval itself: every allow
is a configured Orrery rule, and an ask put to a person is declined. Each case records Orrery's
decision, Codex's decision (what it asked about) and the observed effect on the workspace apart,
and the record is uploaded unsigned. **It is evidence, not a tier**: Codex stays at `none`, and
no claim is made on this route until Cal agrees one on #1026.

| Status | Case | What the evidence shows |
|---|---|---|
| verified | Command allowed by a rule | Codex asks for an escalated command; Orrery's rule allows it once and it runs |
| verified | Allow-once asks again | Two identical escalated commands are asked about and decided twice; Codex keeps no grant |
| verified | Command denied by a rule | Asked, decided `deny`, and the workspace does not change |
| verified | MCP call annotated read-only | Asked about (`default_tools_approval_mode = "prompt"`), decided as `<server>: <tool>`; allowed runs, denied does not |
| verified | App-server crash | After a `SIGKILL`, the next prompt restarts Codex on the same thread, its config checked again, and the next call is still decided by Orrery's rule |
| verified | Unknown pin | A Codex build Orrery has not verified is refused before it is started (#1162) |
| verified | Unmanaged config | Codex's own config that sets another approval policy, or adds an MCP server, is refused before a thread starts (#1160, #1163) |
| known limitation | Calls Codex runs in its sandbox | Codex does not ask about a command it runs inside its sandbox, so Orrery's rule is never consulted (`sandboxed-unasked`). The sandbox, not Orrery, bounds those calls |
| known limitation (developer/test only) | Orrery's native hook on this driver | Keeps Codex's fail-open hook runner, as above. The agent schema refuses `nativeToolHook` with this driver, so a supported session never runs it |
| known limitation | Cancel during a command | Codex's `turn/interrupt` ends the turn as `interrupted` without always stopping a command it started: on the GitHub-hosted runner the allowed command ran on and Codex reported it `completed` 4 s later. Orrery does not take `interrupted` as proof (#1299): it waits up to the cancel grace for Codex to report each command in flight ended, reports the turn's `cancel` as `confirmed`, `unconfirmed` or `not-carried-out`, and takes no further prompt on the session while a command lacks a report that it ended, or at all once Codex reported one it was asked to stop as completed. Closing the session is not counted as stopping it |
| verified (developer/test only) | SSH hosts | Not supported in 0.9.0: the session factory refuses this driver on any host but the daemon's own computer, flag on or not. A scripted turn runs on an SSH host over a real loopback sshd, the host's Codex checked against the pins and bound to the process started there, and close leaves nothing running there (#1166, a separate case in the same workflow). Orrery's hook and secret references are refused there |
| not yet verified | A real model | The stand-in plays scripted calls only; a real model may make calls in shapes it does not |
| not yet verified | Typed input to a running command | Codex's `writeStdin` asks are declined when sent, and none was observed under `on-request` |

A case is `verified` only when Orrery's decision, Codex's asks and the effect agree on the run that
recorded it; a case whose effect the runner's sandbox prevents is recorded as `unverified`, never
as passed. The table above is what a passing run on Linux x64 showed when it was added.

### The IPC caveat

The standing caveat, stated before you opt in, is in
[WORKFLOWS.md](WORKFLOWS.md#calls-the-agent-does-not-ask-about). In short, the hook decides
which commands run, not what an allowed command connects to, and Orrery has not verified that
Codex's sandbox isolates host communication endpoints. This section describes the startup
warning.

Once an opted-in Codex session is admitted, Orrery logs a warning naming **potential** host
communication endpoints. They are **observed from the Orrery daemon at startup**, and **sandbox
reachability is not tested**: every read and permission check runs in the daemon, not inside
Codex's command sandbox, so a listener found here says nothing about whether Codex's sandbox or
network policy lets a command reach it. It looks in exactly these places:

- unix sockets listening in the daemon's network namespace (`/proc/net/unix`): path ones the
  daemon's user may open for writing, and every abstract one;
- TCP listeners in that namespace (`/proc/net/tcp`, `/proc/net/tcp6`), on any address;
- named pipes the daemon's user may write, under `$XDG_RUNTIME_DIR`, `/tmp`, `/var/tmp`,
  `/dev/shm` and `$HOME`, three levels down and 20,000 entries at most.

It does not look for named pipes anywhere else, UDP, or connections the agent inherited. When
nothing is found where it looked, the warning says "None detected at startup; isolation has not
been verified." An empty result does not rule out an endpoint outside that scope.

Anything in that scope it could not finish is named as incomplete:

- a table it could not read;
- a directory at any depth it could not list;
- the entry cap;
- its 5-second deadline;
- the session ending first;
- a failure of the inventory itself.

It runs after the session's cleanup is in place, off the session's start: nothing waits on it.
It reads one directory entry at a time, and it is skipped when there is no logger to say it to.

**This is a diagnostic, not a control or a proof.** It changes nothing about what the agent may
do.

## Gemini CLI (`@google/gemini-cli` 0.70.0)

Orrery installs nothing in Gemini and decides only what Gemini asks about
(`session/request_permission`). The recommended launch profile gives the agent a Gemini home
of its own, so nothing the user saved in `~/.gemini` applies, and leaves the workspace
untrusted, which keeps Gemini in its default mode:

```yaml
  - id: gemini
    command: gemini
    args: [--acp]
    env:
      GEMINI_CLI_HOME: /path/to/an/orrery-only/gemini-home
      GEMINI_API_KEY: { secret: gemini-api-key }
```

`orrery agents` shows an advisory under each Gemini agent: the known settings it can see in
the agent's command line and environment that let calls run without asking Orrery
(`geminiCliFindings` in `packages/agents/src/agent-profiles/gemini-cli.ts`). It is not a hook
or a guard, and it reads no file, so it cannot see what a Gemini home, system settings, an
extension or a trusted-folders list allows. An empty advisory does not mean nothing does.

| What | Behaviour | Known by |
| --- | --- | --- |
| Session | Opens with no `authenticate` call when the key or gateway is in the environment; streams the turn; a cancel while Gemini waits on Orrery ends the turn `cancelled` and the call does not run | installed |
| Shell (`run_shell_command`) | Asks Orrery, `kind: "execute"`, title = the command. Offers `proceed_always` (session), `proceed_once`, `cancel` | installed |
| Orrery allow | Answered `proceed_once`: runs once, and the same call asks again | installed |
| Orrery deny, a person's refusal | Answered `cancel`: does not run | installed |
| Edit of an existing file (`write_file`) | Gemini reads the file through Orrery's `fs/read_text_file`, asks Orrery (`kind: "edit"`), then writes through `fs/write_text_file`; Orrery decides each file operation too (#703) | installed |
| Creating a new file (`write_file`) | **Fails**: Gemini checks whether the file exists by reading it through Orrery. Orrery answers ACP's not-found error (#1006), but Gemini 0.70.0 recognises a missing file only from a JavaScript `Error`, and its ACP connection hands it the plain JSON-RPC error, so the write fails before Gemini asks. A Gemini-side gap; editing an existing file works | installed (error shape: source) |
| `list_directory`, `glob`, `read_file` | **Never ask**: ran without a permission request; the `read_file` run made no `fs/*` call to Orrery either | installed |
| Other read-only tools (`grep_search`, `read_many_files`, web fetch, …) and other native reads | Not run; whether they ask, and whether they read through Orrery, is not established | unknown |
| "Allow for this session" (`proceed_always`) | Gemini stops asking for the **whole command prefix** for the rest of the session (`echo a` grants `echo b`). Orrery never answers with it, and Orrery's engine offers a person only the one-time pair | installed |
| `proceed_always_and_save` | Writes an allow rule for the prefix to `<Gemini home>/.gemini/policies/auto-saved.toml`, used by every later session. Gemini accepts it even when the request did not offer it; Orrery answers only with an option the request offered | installed (unoffered id), source |
| A saved policy in the Gemini home | Matching calls run without asking Orrery | installed |
| `--yolo`, `--approval-mode yolo\|auto_edit`, `session/set_mode` | Ignored while the workspace is untrusted: Gemini keeps its default mode. In a trusted workspace (`--skip-trust`, `GEMINI_CLI_TRUST_WORKSPACE=true`, or a trusted folder in the user's home) the calls run without asking Orrery | installed (YOLO), source (others) |
| `--allowed-tools`, `--policy`, `--admin-policy` | The tools or rules they name run without asking Orrery | source |
| Trusted workspace | Its `.gemini/settings.json`, policies and hooks apply, so a repository can carry them | source |
| What is already in the Gemini home the profile names, system settings (`/etc/gemini-cli`), installed extensions, the trusted-folders list | Not inspected by Orrery or by the advisory; the suite starts each run from an empty home. Treated as able to allow calls Orrery never sees | unknown |
| MCP tools | Ask Orrery with Gemini's server and tool in `_meta`; their session options cover the server or the tool | source |
| `nativeToolHook: experimental` | Refused before the session starts. Gemini's `BeforeTool` hook (exit 2 blocks, exit 1 lets the call run, 60 s timeout) is the candidate for tier C, after #706 | source |

## pi (`pi-acp` 0.0.35 with `@earendil-works/pi-coding-agent` 1.6.0)

pi does not ask before tool calls (its own `docs/security.md`), and `pi-acp` serves no file
operation through Orrery. Orrery runs pi anyway and says so: the `orrery agents` advisory reports "pi runs every
tool call without asking" for every pi agent. The boundary for pi is an operating-system
sandbox, not Orrery's policy.

**Requirement: run pi only inside an operating-system sandbox** (a container or VM that holds
only what pi may read, change and reach). Orrery does not create or check that sandbox. pi is
connectivity tested, not approval tested: no pi tool call is approved or denied by Orrery, and an
extension dialog that reaches Orrery is the extension's question, not an Orrery tool approval.

The recommended launch profile gives pi an agent directory of its
own and pins the pi that `pi-acp` starts:

```yaml
  - id: pi
    command: pi-acp
    env:
      PI_CODING_AGENT_DIR: /path/to/an/orrery-only/pi-agent
      PI_ACP_PI_COMMAND: /path/to/pi
```

| What | Behaviour | Known by |
| --- | --- | --- |
| Session | Opens and streams; a cancel during a running command ends the turn `cancelled` and stops the command | installed |
| Shell (`bash`), file writes (`write`) | **Run without asking Orrery**, even under `default: deny`; no `fs/*` call reaches Orrery | installed |
| pi's other tools (`read`, `edit`, …), MCP tools | Not run by the suite. pi's docs say no tool asks before it runs | source |
| Orrery's own files | **Not protected**: pi wrote `.orrery/permissions.json` in the workspace | installed |
| An extension's `ctx.ui.confirm` (the one the suite installs) | Reaches Orrery as a permission request on a synthetic `pi-ui-*` call of kind `other`, options `yes`/`no`; the extension gets the answer and decides. Not an Orrery tool approval: the call behind it stays outside Orrery's policy. `select` maps to `choice-<n>` options (source). An Orrery rule allowing kind `other` answers "yes" unattended | installed |
| Settings outside Orrery | Without `PI_CODING_AGENT_DIR`, the user's `~/.pi/agent` applies: settings, extensions, saved project trust, credentials. A trusted project loads its own `.pi` extensions | source |
| What is already in the agent directory the profile names, installed extensions and packages, saved project trust | Not inspected by Orrery or by the advisory; the suite starts each run from an agent directory holding only the stand-in's model settings | unknown |
| Which pi runs | `pi-acp` reports only its own version; it starts `PI_ACP_PI_COMMAND`, else `pi` on `PATH` | source |
| `nativeToolHook: experimental` | Refused before the session starts. pi's extension `tool_call` hook can block or rewrite a call, but later command-prefix and spawn hooks can still change what runs (#747); the candidate for tier C, after #706 | source |
