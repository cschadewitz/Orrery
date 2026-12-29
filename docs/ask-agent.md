# Asking an agent one question on its own sign-in

This page is for people working on Orrery. It covers how Orrery can put one question to an agent
that is already installed and signed in (Claude Code, Codex, any ACP agent), and how the
[plain-language rule judge](plain-language-rules.md#a-judge-on-your-own-agent) and an
[eval's judge](#how-an-evals-judge-uses-it) use that instead of an API key.

**Status.** The question part is `@orrery/agents/ask-agent`. The rule judge uses it when a config names an
agent as the judge. The eval judge is behind the incubating flag `evals`, and no command starts one yet.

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
  something before Orrery heard of it, which is why `ownTools` says `present` there. A Claude agent
  over ACP is asked in Manual mode, as in a step: a call that Claude's own rules do not settle reaches
  Orrery, which refuses it. Those rules can still allow a call without Orrery hearing of it first, so
  this does not make the route free of tools, and `ownTools` stays `present`.
- **The agent's own sign-in.** Orrery offers no login and reads no credential file. API keys in the
  daemon's environment are not passed on, so a question does not quietly go on a key's bill. A key
  in the agent's own `env` is used, and `identity.account` says so. With `account: "plan"`, a question goes only
  to a session that says it is on a plan: each one is checked when it starts, and the one chosen is
  checked again just before the question is sent (`not-on-a-plan`). ACP cannot say, so it is refused.
- **Little of the agent's config.** Only its command, arguments, literal `env` and driver are used.
  Agents on another machine, on another daemon or with secret references in `env` are refused.
- **Fixed failure codes** (`AgentAskFailed.code`), never the agent's text.

The asker checks no feature flag, grant or budget. Its caller must: `beforeSend` gets
the very session the question is handed to (its `ownTools` and `account`), in that turn, and a throw
there sends nothing. The asker's own `ownTools` and `identity` are of the session started last, which may
be the next question's.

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

## How the rule judge uses it

The setup is in the [user guide](plain-language-rules.md#a-judge-on-your-own-agent). The code is
`packages/agents/src/review-judge/plain-rule-agent.ts` (config, grant, what a verdict may do) and
`packages/daemon/src/judge-agents.ts` (the running agents).

- **What a verdict can do.** Codex and ACP give advice only: they keep their tools, and dropping an
  answer that came with one is not isolation. Claude may allow the same single reads as a hosted
  judge, because it has no tools of its own; the session a question is about to go to must report
  `ownTools: none`, or it is sent nothing. On every other kind of call Claude advises too.
- **Whose bill.** A Claude or Codex question goes only to a session that reports a plan. ACP cannot report
  one, so its config must say `billing: unverified`.
- **The feature flag** of the Claude and Codex routes is checked when a session's judge is prepared,
  before each question and as it is handed over.
- **The grant** names `agent:<kind>:<agent id>` as its destination. Its provider version covers the
  prompt, the schema, the model, the effort, and the agent's command, arguments and `env`. It is checked
  before each question and again, synchronously, as it is handed over, because an agent may take
  seconds to start in between.
- **The budget** is per agent: another model or effort does not get a new one.
- **Running agents are shared** by every session's judge: at most two with the same setup and four in
  all, each with one more process started for its next question. A kind of call has its own prompt, so
  its own agent. One nobody asks for ten minutes is stopped. A call that finds none free goes to the
  person.
- **Not measured yet:** how accurate and how fast each route is on the judge's evaluation set. That
  decides which routes stay.

## How an eval's judge uses it

An eval suite's `judge` grader has a model grade a finished trial against the author's rubric (#2468).
The question and the reading of the answer are `packages/core/src/evals/judge.ts`; asking the agent is
`evalJudgeAsk` in `packages/agents/src/ask-agent/eval-judge.ts`.

- **What is sent.** The rubric goes in the instructions. The case, what was expected and the named
  artifacts go in the message as one JSON value, so text in an artifact cannot end it and become
  instructions. A model can still be swayed by what it reads. The variant, the agent that did the work and
  the other trials are not in it.
- **What may be sent.** The protected values the caller names are redacted where they appear literally.
  That is not permission to send the rest: an artifact can hold other private content, and the judge's
  model may be an outside service. Nothing here decides that. The experiment runner (#2471) must, before
  it asks a judge.
- **What fits.** At most 256 KiB of material. More than that is `ungraded`, never cut.
- **What an answer can do.** It is one grade: pass or fail, an optional score and one line why. An
  unsure judge, a malformed answer, a refusal, a used tool or five minutes without an answer is
  `ungraded`. A run that did not make the artifact fails without a question.
- **Whose bill.** Any sign-in the agent has: naming it in the suite is the person's choice. The grade
  records the agent, its model, the rubric's digest and the cost the agent reported, apart from the
  trial's own cost. Once a question was sent, a cost that was not reported is recorded as unknown, and
  one reported before the answer failed as the least it was. Grading that is stopped has no grade, but
  still returns what is known of its cost.
- **What is logged.** Fixed codes, never the errors an agent or its start threw.
- **The agent's tools.** As in the table above: a Codex or ACP judge still has them, and dropping its
  answer does not undo what one did. The Claude Agent SDK route has none.
- **One agent for one question.** It is started for the question, on the agent's `defaultModel`, and
  stopped after it.
