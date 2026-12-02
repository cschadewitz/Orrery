---
id: memory-bench/review
name: Memory benchmark - review and finish the change
requires: [report]
produces: review-notes
---
<!-- memory-bench step=review -->
You are working in the repository at `{{ workspace.cwd }}`. Another agent has just done the
request below and left its changes in the working tree. Check the change against the request and
against the conventions the repository and the people who work in it already follow, and fix
whatever falls short yourself.

## Request

**{{ request.title }}**

{{ request.body }}

## The first agent's report

{{ artifacts.report.content }}

## Output

Write short review notes: what you checked, what you changed, and anything still open.
