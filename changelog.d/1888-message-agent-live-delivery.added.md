- **engine, daemon:** `message_agent` and `operator.controlSession` reach a running step through
  the shared steer-or-checkpoint live delivery (behind the experimental `coordinator` flag), the same
  module peer steering uses, for steps outside a collaboration group. A route with a native steer
  takes the words into its running turn; an ACP step now takes them at its next prompt, marked as
  from a person, and words no prompt took are dropped when the step ends and the run log says so.
  `delivery` maps the module's outcome: `steered` (or `unknown` when the route could not confirm),
  `next-prompt`, or `not-deliverable` when it refused, including over the per-step or per-minute
  steering bound. Words held for the next prompt count against those bounds just as steered words
  do, so a route with no native steer cannot pile up more. Never a second prompt. No protocol change.
