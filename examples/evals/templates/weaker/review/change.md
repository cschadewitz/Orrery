---
id: weaker/review/change
name: Review a change, without the team's rules
description: The same review with the team's rules left out. Deliberately worse.
produces: review
---
You review one change to a small TypeScript service. Everything you need is below; you do not need to look at other files or run anything.

Ask for changes when the change has a bug. Otherwise approve it: do not ask for changes over taste, or for extra work.

## The change

```diff
{{ vars.change }}
```

## Your review

Write the file described below. Its front matter has one field, `verdict`: `approve` or `changes-requested`. Under it, write one to three sentences.
