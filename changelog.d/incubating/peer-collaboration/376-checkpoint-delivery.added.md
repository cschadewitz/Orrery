- **engine:** Peer messages reach an agent step at prompt boundaries on every route: waiting
  messages are framed under a fixed notice with their verified senders and sent with the next
  prompt, counted received only once the turn that carried them completed (a cancelled or failed
  turn hands them back marked as a possible repeat), and messages that arrived during the last turn
  get up to the node's inbox turns (default 1). Never into a running turn, and never on a delegated
  step. The run records an `agent.peer.delivered` step event with ids and counts only. Off behind
  `peer-collaboration`.
