# Asking an agent one question on its own sign-in

This page is for people working on Orrery. It covers how Orrery can put one question to an agent
that is already installed and signed in (Claude Code, Codex, any ACP agent), and the plan for
letting the [plain-language rule judge](plain-language-rules.md) use that instead of an API key.

**Status.** The question part is built: `@orrery/agents/ask-agent`. No feature uses it yet, and
nothing in a config turns it on. The judge part, below, is a design.

## What it does

`openAgentAsker({ agent, model, effort, system, schema })` starts the agent and returns an asker.
`ask(text)` returns the model's text; the caller checks it against the schema. The agent's `driver`
chooses the route.

| | Claude Agent SDK | Codex app-server | ACP |
| --- | --- | --- | --- |
| The agent's own tools | none | present, in a read-only sandbox | present |
| What tells the model its job | the caller's text replaces Claude Code's prompt | the caller's text replaces Codex's instructions | the caller's text goes in the message, under the agent's own prompt |
| The answer's shape | asked for in words | enforced by Codex (`outputSchema`) | asked for in words |
| Conversation kept on disk | no | no (an ephemeral thread) | up to the agent |
| Whose bill, as far as Orrery can tell | plan or API key | plan or API key | unknown |

On every route:

- **One question, one session.** Each question gets a new process in its own empty directory, which is
  removed when that process has stopped, and Orrery puts no question in another one's conversation.
  That is as far as it goes for an agent with tools: a directory is not a sandbox, and dropping an
  answer does not undo what a tool did. A Codex or ACP agent may leave something elsewhere on the
  machine, such as its own history, that a later one could read. The next session is started
  while a question is being answered, so a question usually meets an agent that is already running
  (`warm`). `ready()` waits for that.
- **An answer is only words.** If the agent uses a tool, or asks to, the answer is dropped
  (`used-a-tool`). On Claude nothing can have run by then. On Codex and ACP a tool may have read
  something before Orrery heard of it, which is why `ownTools` says `present` there.
- **The agent's own sign-in.** Orrery offers no login and reads no credential file. API keys in the
  daemon's environment are not passed on, so a question does not quietly go on a key's bill. A key
  in the agent's own `env` is used, and `identity.account` says so. With `account: "plan"`, a question goes only
  to a session that says it is on a plan: each one is checked when it starts, and the one chosen is
  checked again just before the question is sent (`not-on-a-plan`). ACP cannot say, so it is refused.
- **Little of the agent's config.** Only its command, arguments, literal `env` and driver are used.
  Agents on another machine, on another daemon or with secret references in `env` are refused.
- **Fixed failure codes** (`AgentAskFailed.code`), never the agent's text.

The asker checks no feature flag, grant or budget. Its caller must.

### How far it is tested

- All three routes run against stand-ins in every test run (`ask-agent.test.ts`).
- Claude also runs against an installed Claude Code with a scripted model
  (`ask-agent-claude-acceptance.test.ts`, in the Claude Agent SDK acceptance workflow). The model is
  offered no tool; one that calls `Bash`, `Read` or an MCP tool anyway gets nothing run; and the
  person's `CLAUDE.md`, hooks and MCP servers do not reach it.
- Codex and ACP have not been run against a real agent here.

Claude Code loads some plugins of its own whatever its settings say. Orrery switches off the ones it
knows and refuses a session that reports any other, so **a new Claude Code release can stop this
route until Orrery knows its new plugins**. The question then fails as `unsupported`.

## The plan for the judge

```yaml
review:
  plainRules:
    enabled: true
    judge:
      provider: { kind: claude-agent-sdk, agent: claude, model: haiku }   # or codex-app-server, acp
```

- **Off by default, per route.** `kind` must be the named agent's driver. The Claude and Codex kinds
  also need their experimental feature on (`claude-agent-sdk`, `codex-app-server`), checked when a
  session opens and again before every question. Claude's carries the warning that feature already
  has: the integration is not officially approved; use it at your own risk.
- **What a verdict can do.** Codex and ACP give advice only, and a person always answers: they keep
  their tools, and dropping an answer that came with one is not isolation. Claude may
  allow the same single reads as today's judge, because it has no tools of its own. A session that
  does not report `ownTools: none` gives advice only.
- **The same consent.** There is no address or key to name, so the disclosure grant names the route
  and the agent, and its provider version covers the model, effort, prompt and schema. Changing any
  of them needs a new grant.
- **The same limits.** The daily budget is reserved before each question, and the 5-second limit
  stands. A question that meets a cold agent may miss it, and the call then goes to the person.
- **The same input.** The judge sees what it sees today: the rule's sentence and Orrery's own
  description of the call.
- **Warm agents are shared.** Starting one for every session would be slow, so the daemon keeps an
  asker per agent, model and effort, stops it when idle and closes it on shutdown.
- **Setup shows it.** `judge.status`, the app's checklist and `orrery auth issue --judge-disclosure`
  name the agent and its sign-in in place of the address and key.

Which routes are finished depends on how accurate and how fast each is on the judge's evaluation
set.
