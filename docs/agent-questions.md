# Agent questions

An agent can ask the person running it a question in the middle of a turn: Claude's
`AskUserQuestion`, a Codex question (`request_user_input`), or a form an MCP server asks for
through its agent. Over ACP these arrive as `elicitation/create` with a form. Orrery shows the
question where permission asks appear, and sends the person's answer back to the agent
(#1133 for Claude, #1169 for Codex).

## What the person sees

- **In the app**, a question card in Attention and in the run's step, beside permission asks:
  the agent's message, who is asking, and the form. **Answer** sends the form; **Decline** tells
  the agent the person would not answer. There is no "always": a question is answered once.
- **At the terminal** (`humanInput.mode: cli`), one prompt per field, after Orrery's own label
  and a warning that answers go to the agent, are recorded, and must not be secrets. The agent's
  text is printed inert and indented: control characters, escape sequences, carriage returns
  and bidirectional overrides show as `?`. An empty line skips an optional field and `!decline`
  declines the whole question.

A yes/no field is two explicit choices, neither picked unless the agent gave a default.

The answer is recorded in the run's log (`human.answered`), like any other answer.

## What Orrery offers and refuses

Orrery advertises form elicitation (`clientCapabilities.elicitation.form`) at `initialize` when a
session can ask somebody. It does not offer URL elicitation, so it never sends a person to a
page an agent names. The form Orrery shows is a closed subset of the agent's JSON Schema: single
choice, multiple choice, text, number and yes/no fields, within fixed limits
(`ELICITATION_LIMITS`). Orrery **declines** without showing anybody:

- a form with a field outside that subset, rather than showing part of it;
- a form with a constraint Orrery does not enforce (`pattern`, `exclusiveMinimum`, `multipleOf`,
  a text `format` other than email, uri, date and date-time, and so on), rather than dropping
  it: both checks of the answer read Orrery's form, so a dropped constraint would go unchecked;
- a form that asks for a secret (`writeOnly`, `format: password`, or Codex's `isSecret`): the
  answer would be written to the run's log;
- a form with no fields. That is a confirmation, the shape an approval takes, and a question is
  never permission authority;
- a URL elicitation, or one for a request rather than this session's live prompt.

A question for another session, or one that arrives outside a live turn, is cancelled.

## Who answers

Only a person. The permission policy, its rules and the plain-language judge never answer a
question, and nothing answers one on a person's behalf:

- an unattended run (`humanInput.mode: auto`) asks nobody, even with an `option` configured,
  and the agent hears `cancel`;
- a question never parks a run. Like a permission ask it holds the agent's turn open, so it can
  only be answered while that turn's callback is pending; after a daemon restart, or once the
  turn ends, it is gone and the agent hears `cancel`. `orrery answer` on a parked run refuses one.

The daemon checks every answer against the form the agent sent, field by field, before it is
recorded: a value outside a field's options or bounds, an unknown field or a missing required
field is refused and the question stays open. The engine checks it again before it reaches the
agent.

`cancel` and `decline` mean different things to the agents: Claude treats a decline as the
person skipping the question and a cancel as the tool call being stopped; Codex answers its
question blank either way.

## Which agents

Agents opened through the generic ACP session, which is how Claude (`claude-agent-acp`) and
Codex (`codex-acp`) run, are offered questions. Agents with a provider guard (GitHub Copilot
CLI, OpenCode, Cline) are not: questions were not part of the pinned behaviour their guard
vouches for, so they refuse `elicitation/create` as before (`agent-support.md`). Their own
question tools can be added per agent once their behaviour is pinned.

On the Claude Agent SDK driver (`driver: claude-agent-sdk`), Claude's `AskUserQuestion` is put to
a person as the same form Claude's ACP adapter sends, with the same rules, and the answer fills in
the tool's input (#1135, `docs/agents/claude-agent-sdk.md`). The Codex app-server route handles
questions separately (#1170), with the same card and the same rules. On the Codex app-server route:

- Codex's `item/tool/requestUserInput` becomes one form for all of a call's questions: a choice
  per question with options (and an "Other" box when Codex offers one), a text box for a
  question without options, nothing required. The answer reaches Codex as the picked label and
  any typed text as `user_note: <text>`, as Codex's own terminal UI answers. A decline, no
  answer, a turn that ended, or a non-blocking question whose time ran out answers nothing.
  A question that asks for a secret is never shown. Codex offers its question tool outside Plan
  mode only because Orrery turns it on, and only where somebody can be asked.
- An MCP server's own form (`mcpServer/elicitation/request` in `form` mode, not Codex's ask
  about running a tool) is shown from one of the agent's configured servers only, in a live
  turn, prefixed with the server's name, and only while the one call of that server Codex started in
  that turn still runs. With no such call, or several running at once, it is declined. A URL elicitation is declined.
- A person's answer counts only while its request is still open: the turn has not ended or been
  cancelled, Codex has not resolved the request itself (`serverRequest/resolved`), and, for a
  form, the server's call still runs. This is checked again in the same tick the answer is
  written to Codex; a request retired before then gets the no-answer result instead.

## For clients

An agent question is a `question` input (`inputs.list`) whose `context.elicitation` is the form
(`ElicitationFormSchema` in `@orrery/protocol`). It carries `live` like a permission ask, and is
answered through `inputs.answer` with that `live` target and, as `optionId`, the JSON of the
answer: `{"action":"accept","content":{...}}` or `{"action":"decline"}`
(`encodeElicitationAnswer`). `always` is refused for it. A client that does not know the form
sees a free-text question whose plain text answers are refused, so nothing reaches the agent by
accident.

The operator surface (`docs/mcp-operator.md`) answers one the same way: its `inputs` page shows
a live question's `form` (and none of the rest of its context), and `operator.answer` with
`lifetime: "live"` delivers the JSON answer into the turn, checked against the form as above.
It keeps the operator surface's limits: a question whose row is over 12 KiB is listed as one to
answer in the app (`question-answer-in-app`, with no form or target), and an answer over 16,384
characters is refused with a pointer to the app. The question stays open in the app either way.

Code: `packages/core/src/model/elicitation.ts` (the form and the answer check),
`packages/agents/src/acp-session.ts` (`askElicitation`), `packages/engine/src/orchestrator.ts`
and `live-input.ts`, `packages/app/renderer/src/attention/question-card.tsx`.
