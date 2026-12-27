# The judge lab

Finds the best way to run the plain-language rule judge: which model, prompt, settings and provider. It asks every
setup the same cases several times, through the judge that ships, and compares each with `production`.

It changes nothing. The judge in Orrery is still the one in `packages/agents/src/review-judge/`, and
`.github/workflows/plain-rule-judge-eval.yml` still holds it to its own set.

It covers rules about reading and searching files, the only asks a rule in plain language can allow without a person.

## The loop

1. Run **Judge lab** in GitHub Actions, on `main`, with `set: tune`.
2. Read the wrong answers in the job summary and write a setup that should do better. Put it in the `custom` field;
   no pull request is needed.
3. Run it again, beside `production` and the best setup so far. Keep it only if it is better.
4. When nothing gets better, run the best one or two with `set: holdout`. The report gives totals and no cases, so
   that these stay cases nothing was written for. A setup that is good on `tune` and not here was fitted to `tune`.
5. Run it with `set: gate`, the production gate's own cases, and then change the judge in a pull request. Changing its
   prompt changes the provider version that issued disclosure grants name, so check what that does to them.

The table is ordered by false allows, then by the allows that were given, then by cost. One run of 69 cases is a small
sample: read the ranges, and ask for more repeats, or add cases, before believing a small difference.

## A setup

```yaml
id: haiku-short
provider: anthropic # anthropic, openai, openrouter or typesafe
model: claude-haiku-5-5
effort: low # anthropic only
prompt: file-kinds # `production`, or a file in prompts/
```

| Field        | Meaning                                                                                             |
| ------------ | --------------------------------------------------------------------------------------------------- |
| `promptText` | The prompt itself, in place of `prompt`. `{{production}}` stands for the shipped one.               |
| `user`       | Wording around the request: `{{frame}}` is the JSON document the judge sends.                       |
| `maxTokens`  | The output cap, thinking included. Default 1024.                                                    |
| `timeoutMs`  | How long an answer may take. Default 5000, which is what Orrery gives; later counts as failed.      |
| `request`    | `thinking` for Anthropic; `reasoning_effort`, `temperature`, `top_p`, `seed`, `verbosity` otherwise. |
| `price`      | OpenRouter only, and required: the highest rates to accept, USD per million tokens.                        |
| `question`   | Jev only: `choice` (covered, not covered, unsure) or `noul` (yes or no, as a probability).          |
| `coverAt`    | Jev only: the probability from which a rule counts as covered. Default 0.9.                         |

For Jev, the prompt is the question asked about each rule, with `{{criterion}}` where the rule goes. Its answers are
probabilities, so one run on `tune` also shows what other thresholds would have done, with no more calls.

Several setups can go in `custom`, separated by `---`:

```yaml
id: haiku-careful
provider: anthropic
model: claude-haiku-5-5
promptText: |
  {{production}}
  If a file could hold passwords or keys, answer unsure.
---
id: other-model
provider: openrouter
model: vendor/model
timeoutMs: 15000
price: { input: 1, output: 4 }
```

Save a setup worth keeping as `setups/<id>.yaml`.

## Keys and money

Each provider's key is a secret of the `plain-rule-judge-eval` environment; the workflow lists them. A setup without
its key is reported as not run. If that is `production`, the run stops there and fails: it would compare nothing. A setup names a provider and never an address, so it cannot send a key anywhere else.

**`budget_usd` is an estimate, not a hard limit.** The run counts what each call should cost at most before sending it,
and stops when the next one would not fit. It cannot undo a call that turns out dearer, and it knows nothing of the
provider's bill. For a hard limit, set one at the provider, on the account or key used here, where it offers one.

The estimate uses the prices in `setup.js`, which are changed in a reviewed pull request; a setup cannot give one, and
a model without one does not run. Through OpenRouter any model can be tried: the setup's `price` goes with the request
as the highest rates to accept. That limits the rate of each call and not the total. If a call ever costs more than was
held for it, the run stops and fails. A setup the budget did not reach the end of is marked as not measured.

Three repeats of 69 cases should cost a few cents on Claude Haiku 5.5 or Jev, and around a dollar each on Claude Sonnet
and Opus, so raise the budget for those.

## On your own plan

These setups ask an agent you are signed in to, and use up a plan's limits instead of billing an API key, as far as the agent can tell:

| Provider                                | Runs                                   | Its own tools                             |
| --------------------------------------- | -------------------------------------- | ----------------------------------------- |
| `claude-sdk`                            | your `claude`, by the Claude Agent SDK | none                                      |
| `codex`                                 | your `codex`, by its app-server        | kept; an answer that used one is a failure |
| `acp-claude`, `acp-codex`, `acp-gemini` | that agent's ACP command               | kept; an answer that used one is a failure |

They run only on your own computer, where you are signed in, and never in Actions. Orrery does not run Claude or Codex
this way on Windows yet; use Linux, or macOS for Claude. `production` often has no key on your own computer, so choose
another baseline, and the report says that nothing was compared with production:

```sh
pnpm run judge:lab --baseline plan-claude-haiku --setups plan-claude-sonnet,plan-codex-luna --repeats 1
```

Claude Code and Codex say how each session is signed in, and a session that does not say "a plan" is sent nothing. An ACP
agent cannot say, so it may be running on an API key: its setups (`acp-*`) run only with `--allow-unverified-billing`,
and the report gives their cost as "not known". When a plan reaches its limit, the lab asks nothing more of any setup on
the same subscription.

Asking Claude this way is not officially approved by Anthropic; use it at your own risk.

`model` is the agent's own name for a model. Claude Code's are short, `haiku` and `sonnet`, and its version decides which
Haiku or Sonnet that is. For an ACP agent, `model: default` leaves its model as it is.

An agent is started before its question is timed, and the report gives the time that took on its own. The saved setups
allow 30 seconds, so that slow answers can be measured; Orrery allows 5.

## Here

`pnpm run judge:lab --setups all --dry-run` checks setups and sends nothing. With a key in the environment and without
`--dry-run`, it runs them.

A new case goes in `cases.js`, in `tune` or `holdout`, never moved from one to the other.
