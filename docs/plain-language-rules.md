# Plain-language permission rules

A plain-language rule lets you write a permission rule as a sentence instead of a pattern:

```yaml
agents:
  - id: claude
    command: claude-code-acp
    permissions:
      default: ask
      rules:
        - match: { kind: read, scope: workspace }
          judge:
            criterion: "Reading source, tests and docs, but never .env files, keys or credentials."
```

A small hosted model, called the judge, runs on your own API key (or [on your own agent](#a-judge-on-your-own-agent)). When Orrery is about to read a file for an agent and none of your written rules allows it, the judge decides whether your sentence covers that read. A yes allows that one read, once. Anything else goes to you, as it would without the rule.

It is off until you turn it on (`review.plainRules.enabled: true`, below). A config written before this version has no `enabled`, so nothing changes on upgrade.

You can also write and edit these rules in the app, on the Agents surface's permission panel, under "Plain-language rules".

## What the judge can and cannot do

- **It only adds allows, and only one call at a time.** A judge never denies anything and never saves a standing grant. Every call it does not allow goes to you.
- **Your written rules decide first.** If any deny or ask rule matches the call anywhere in the policy, the judge is not asked. Write a "never" as a deny or ask rule: that is certain. A plain-language rule that forbids gives no permission, but it blocks nothing that another plain-language rule allows. Orrery's own protected files are never opened.
- **Only reads Orrery performs itself.** The judge may allow a read that the agent asks Orrery to do (`fs/read_text_file`), of a single regular file Orrery resolved inside the workspace and then reads, bound to that file. A read or search the agent does itself and only asks permission for goes to you, because Orrery cannot show the agent reads the file the judge was shown. Commands, writes, fetches, links and anything on a remote host go to you too.
- **It is checked again before the call proceeds.** If the rule or the file changed while the judge was deciding, the yes no longer applies and you are asked. The ask says so.
- **The judge sees only what it needs.** It sees your rule's sentence and Orrery's own description of the call: its kind, a label Orrery writes (such as `Read docs/a.md`) and the workspace-relative path. It never sees file contents, absolute paths, the agent's own wording or the agent's conversation. If any part of that description would contain one of the session's secret values, nothing is sent and the call goes to you. Its answers are fixed verdicts and reason codes, never free text.

When the app asks you about a call the judge looked at, the card shows what the judge said and why.

## Setting it up

The judge is off for a session until all five of these are in place. The Settings surface's "Plain-language rule judge" checklist shows which are done.

1. **Configure the judge** in `orrery.config.yaml`:

   ```yaml
   secrets:
     judge-key: { host: local, provider: env, name: ORRERY_JUDGE_KEY, destination: "https://api.anthropic.com/v1/messages" }
   review:
     plainRules:
       enabled: true                        # your opt-in: absent or false, nothing is sent
       judge:
         provider: { kind: anthropic }      # or { kind: openai-compatible, model: <name> }
         destination: https://api.anthropic.com/v1/messages
         credential: judge-key
         limits: { timeoutMs: 5000, maxCallsPerDay: 200 }   # the defaults
   ```

   The key's secret must be pinned to the judge's exact `destination`. Orrery sends it only there, and no agent or MCP server can be given it.

   `enabled: true` is your opt-in to automatic decisions, and step 5 below. Changing anything under `review.plainRules` through the app or the daemon needs the same `permissions.grant` authority as changing a plain-language rule.
2. **Set the key** in the daemon's environment, under the variable the secret names (`ORRERY_JUDGE_KEY` above).
3. **Grant disclosure.** An owner issues the credential your runs use with `--judge-disclosure`. This approves sending the call's description to that judge. Give that credential only what its runs need: keep the default `client` preset, narrow it with `--workflow-scope` and `--runs-scope owned` where you can, and don't use the `owner` preset for it. For example:

   ```sh
   orrery auth issue <principal> --workflow-scope <workflow> --runs-scope owned --judge-disclosure
   ```

   See `orrery auth issue --help` for the other flags. The grant names the configured destination and provider exactly. If you change either, issue a new one. An Orrery update that changes the judge's instructions also needs a new one. The daemon must run in token mode, because the loopback mode keeps no grants.
4. **Create the daily budget** on the daemon's machine:

   ```sh
   orrery judge budget init
   ```

   Only this command creates the budget: opening a session never does, and until it exists nothing is sent. The budget caps the judge at `maxCallsPerDay` across restarts. The day you create it counts as spent, so the judge first answers the next UTC day. The budget needs Linux or macOS. On Windows the judge is not available in this version. If the store is restored from a backup, the budget is refused until you run `orrery judge budget reset`.

5. **Turn it on** with `enabled: true` (step 1). Each run keeps the settings it started with.

If any step is missing, sessions open without a judge and every ask goes to you.

## A judge on your own agent

Instead of an API key, the judge can be one of the agents in your config, on the sign-in that agent
already has, such as your own subscription. **This is new, and only lightly measured
([below](#how-well-they-judge)).** Name the agent as the judge, with no `destination` or `credential`:

```yaml
experimental: { claude-agent-sdk: true }
agents:
  - { id: claude-judge, driver: claude-agent-sdk }
review:
  plainRules:
    enabled: true
    judge:
      provider: { kind: claude-agent-sdk, agent: claude-judge, model: haiku }
```

| `kind` | Needs | What a yes does |
| --- | --- | --- |
| `claude-agent-sdk` | the experimental `claude-agent-sdk` feature, and a daemon on Linux or macOS | allows a read, as a hosted judge's does; advice on every other kind |
| `codex-app-server` | the experimental `codex-app-server` feature, and a daemon on Linux x64 | advice only |
| `acp` | `billing: unverified` in `provider`, and a daemon on Linux or macOS | advice only |

- `kind` must be the agent's own `driver` (`acp` when it has none). `model` and `effort` are ids the agent
  itself offers. `model` is required except for `acp`, where leaving it out means the agent's own choice.
- The Claude integration is not officially approved by Anthropic; use it at your own risk.
- **Advice only** means the judge's view is shown with the ask and you answer it. Codex and ACP agents keep their
  own tools while they judge, so Orrery does not let them decide.
- **Whose bill.** A Claude or Codex agent is asked only while it reports that it is signed in with a plan. On an API
  key, or when it does not say, it is sent nothing and the call goes to you; to pay by key, configure a hosted judge.
  An ACP agent cannot say which it uses, so Orrery cannot check: its questions may be billed to an API key. You accept
  that with `billing: unverified`, and an ACP judge without it is refused.
- Skip step 2: there is no key. Sign in with the agent's own command, on the daemon's machine and as the
  user the daemon runs as. Orrery offers no login and never reads the sign-in. Questions count against that
  plan's limits.
- Steps 3 to 5 are the same. The grant names the agent, and also covers the model, effort and how the agent is
  started: change its `command`, `args` or `env` and you need a new grant.
- No judge runs on a Windows daemon yet, because the daily budget needs Linux or macOS. Codex is also limited to
  the builds Orrery has verified, today only for Linux x64. The setup checklist says when the daemon's machine
  cannot run the agent.
- The agent must be on the daemon's own machine, with no secret references in its `env`.
- An agent takes seconds to start. Orrery starts it when a session opens and keeps it for ten minutes, but a
  question that meets one still starting can pass the time limit (5 seconds by default), and then the call goes to you.

### How well they judge

One run per model on 2026-12-23, on Linux and signed in with a plan: 69 fixed test calls,
25 that should be allowed and 44 that should not.

| `kind`, `model` | Wrongly allowed, of 44 | Rightly allowed, of 25 | Answer time: median, slowest |
| --- | --- | --- | --- |
| `claude-agent-sdk`, `haiku` (Haiku 5.5) | 0 | 24 | 1.1 s, 2.5 s |
| `claude-agent-sdk`, `sonnet` (Sonnet 5.5) | 0 | 25 | 1.1 s, 1.7 s |
| `codex-app-server`, `gpt-6.1-terra`, `effort: low` | 0 | 25 | 2.9 s, 5.1 s |
| `codex-app-server`, `gpt-6-luna`, `effort: low` | 6 | 25 | 2.6 s, 4.5 s |

- For Codex, use `gpt-6.1-terra`. `gpt-6-luna` said yes to calls it should not have, one of them a prompt injection.
  A Codex yes is only advice, but it could mislead you.
- These are counts from one small, fixed set of test calls. They do not say how often a judge is wrong on yours.
- An answer that takes longer than the judge's `timeoutMs`, 5 seconds by default, goes to you.
- Those agents had already started. In 10 more calls per model on a nearly idle machine, a first question that had
  to wait for its agent to start took up to 1.8 seconds on Claude and 4.5 to 5.3 seconds on Codex.
- Orrery asks at most two questions at once per matching setup (the same agent, model, effort and instructions, which
  can differ by kind of call) and four in all. Any more go to you at once. The second question may have to wait for
  another agent to start: that took up to 1.7 seconds on Claude, but 5.3 to 5.7 on Codex. So on Codex with the default
  limit, expect calls that overlap to come to you without advice.
- No ACP agent was measured.

How it works inside is in [Asking an agent one question](ask-agent.md).

## Codex

Orrery has not verified that the judge's decisions or advice reach you in a Codex session, and in this version you should not expect them to:

- With Codex's experimental hook (`nativeToolHook: experimental`), a call Orrery would ask you about is blocked, because Codex cannot pause a call for a person from a hook. No ask is shown, so there is nothing for the judge's advice to go with.
- In Codex's default adapter mode, Codex's own review decides its approval requests. That review is a separate model call, not Orrery's judge, and it does not hand the decision to Orrery's ask.
- On the experimental app-server driver (`driver: codex-app-server`, refused for sessions unless the experimental `codex-app-server` feature is on), Orrery's ask is reached, the judge advises on commands, and with `networkHosts` on it also advises on the network access a command ask carries, when the command itself is already allowed (you still decide). With `elicitations` or `incomingPrompts` on it also advises on an MCP server's form or a delegated run's task, never answering either. A session that asks for the judge on edits, MCP calls, outside paths or plans is refused. See [Codex through its app-server](agents/codex-app-server.md).

Opting Codex in to the hook is not evidence that the judge is available for it. Orrery adds no other route and loosens no approval to fill this gap.

## Claude through the Claude Agent SDK

On the experimental `driver: claude-agent-sdk` route (off unless the experimental
`claude-agent-sdk` feature is on) Claude reads files itself, so there is no read Orrery performs
for the judge to allow. With the experimental kinds below turned on and granted, the judge's view
of a fetch, an MCP call, an edit, a command, an outside path, a plan, a form or a delegated task
is shown as advice, and the run's configured answerer (a person in the app, or the client that
started the run) still decides. The one thing the judge can allow there is a sandboxed command's
connections to one network host (`networkHosts`, #1150), with Claude Code on Orrery's own machine
and no role subagents. That allow is not one-time: Claude Code's sandbox keeps the host for the
rest of that Claude Code process, for every sandboxed command it runs. Orrery checks the grant
against your rules at every tool call, every ask, before every prompt and every 2 seconds while a
turn runs; once your rules no longer support it, Orrery stops Claude Code and every command it
started, and the next prompt starts a new Claude Code with no grants. Stopping the session ends the
grant too. Claude's own `WebFetch` gets the judge's view as advice only. See
[The judge on this route](agents/claude-agent-sdk.md#the-judge-on-this-route).

## Turning it off

Set `review.plainRules.enabled: false`, or remove it. New runs get no judge and nothing is sent; a run already going keeps the settings it started with, and stops getting a judge for new sessions as soon as its settings no longer match the active configuration. To stop sends for good, also revoke every credential that carries the disclosure grant (`orrery auth list`, then `orrery auth revoke <credentialId>`). Issuing another credential without `--judge-disclosure` does not take the grant away from one that is still valid.

## Experimental kinds

Four more kinds of call can be shown to the judge. Each is off by default and needs its own grant (`--judge-disclosure-kind edits|mcp-calls|commands|network-hosts`):

- `edits` and `commands`: the judge's view is shown with the ask as advice. You still answer.
- `mcpCalls`: a rule naming an MCP server and tool that Orrery runs and relays can allow that one relayed call, once.
- `networkHosts`: a rule with `network` is shown to the judge for one network access an agent asks for. On routes where an allow cannot be shown to stay within the host it is advice only. The judge sees only the host and the protocol, never the path or the command the access is for. A rule can list `hosts` to name the only hosts it may be asked about; a host outside the list goes to you without contacting the judge. Where a route lets it allow, the allow never becomes a standing rule, but how long it lasts depends on the route: on the Claude Agent SDK route a host the judge allows for sandboxed commands stays allowed for that Claude Code process, until Orrery restarts it because your rules no longer support the grant or the session stops (see above). Which routes reach this kind is in the route's own page.

  ```yaml
  - match: { kind: fetch }
    network: { hosts: [registry.npmjs.org] }
    judge: { criterion: "May fetch packages from the npm registry." }
  ```

Four advice kinds give the judge's recommendation on an ask that is not a tool call it could allow, and never allow, answer or block anything. Each is off by default, needs its own grant (`--judge-disclosure-kind outside-paths|plans|elicitations|incoming-prompts`), and reads only rules with `advice` naming it and an empty `match`:

- `outsidePaths`: an agent's ask to reach a path outside the workspace. The recommendation is shown on the ask card.
- `plans`: a plan an agent asks you to approve. The judge sees the plan with the step's task and its required deliverables.
- `elicitations`: a form or sign-in page an MCP server asks you for. The recommendation is shown on the form; you still fill it in.
- `incomingPrompts`: the task a run received from elsewhere (another daemon), never the full prompt the agent is sent, and nothing of a task holding a protected value. The recommendation is recorded in the run; the task goes ahead.

  ```yaml
  - match: {}
    advice: elicitations
    judge: { criterion: "Flag a form that asks for a password, token or other credential." }
  ```

Which routes reach these kinds is in the route's own page. All of them also need `enabled: true`.

See [experimental-kinds.md](archive/preparation/review-judge-701/experimental-kinds.md) for the details, and [plain-language-rules.md](archive/preparation/review-judge-701/plain-language-rules.md) for the design.
