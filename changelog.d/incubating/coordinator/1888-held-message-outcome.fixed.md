- **engine, daemon (protocol 2.162):** a `message_agent` answered `next-prompt` is no longer dropped
  without telling the coordinator (behind the incubating `coordinator` flag). The run log now says
  of each person's message an ACP step held for its next prompt whether that prompt took it
  (`agent.session.controlled` `guidance: "sent"`) or the step ended first (`guidance: "dropped"`),
  with its approver and never the words. At the start of a later turn the coordinator's agent is
  told which, once: went with the next prompt, NOT delivered, or unconfirmed when the agent's route
  held the words itself or the run is on a linked daemon. A message a step's daemon lost on a
  restart counts as not delivered. Guidance a `prompt.pre` gate blocked is logged dropped too.
