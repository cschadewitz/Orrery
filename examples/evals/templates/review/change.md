---
id: review/change
name: Review a change
description: Reviews one change against the team's rules.
produces: review
---
You review one change to a small TypeScript service. Everything you need is below; you do not need to look at other files or run anything.

## The team's rules

1. Calls to another service that may fail are retried with `withRetry` from `src/retry.ts`. A change does not write a retry loop of its own.
2. A setting read from the environment is described in `docs/settings.md` in the same change.
3. A field that holds a time ends in `_at`, such as `paid_at`.

Ask for changes when the change breaks one of these rules, or has a bug. Otherwise approve it: do not ask for changes over taste, or for extra work the rules do not require.

## The change

```diff
{{ vars.change }}
```

## Your review

Write the file described below. Its front matter has one field, `verdict`: `approve` or `changes-requested`. Under it, write one to three sentences. For each rule that is broken, name what the rule asks for, such as the function, file or ending.
