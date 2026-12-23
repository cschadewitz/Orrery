- **engine, daemon (protocol 2.162):** a `message_agent` answered `next-prompt` is no longer dropped
  without telling the coordinator (behind the experimental `coordinator` flag). For each message a
  person sent that an ACP step held for its next prompt, the run log now records one outcome
  (`agent.session.controlled` `guidance`), with the person who approved it and never the words:
  - `sent`: the prompt that carried it was answered.
  - `unconfirmed`: that prompt was interrupted after it may have reached the agent.
  - `dropped`: no prompt sent it before the step ended. This includes guidance a `prompt.pre` gate
    blocked, or a send Orrery refused before handing it over.
  At the start of a later turn, the coordinator's agent is told which outcome it was: sent, NOT
  delivered, or unconfirmed. A message is unconfirmed whenever the log is ambiguous: no outcome
  record, a route that held the words itself, or a linked daemon. The coordinator repeats the
  notice until a turn that carried it is answered.
