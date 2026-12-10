- **engine:** Peer messages reach an agent step at prompt boundaries on every route: waiting
  messages are framed under a fixed notice with their verified senders and sent with the next
  prompt, counted received once the agent takes the turn, and messages that arrived during the last
  turn get up to the node's inbox turns (default 1). Never into a running turn. The run records an
  `agent.peer.delivered` step event with ids and counts only. Off behind `peer-collaboration`.
