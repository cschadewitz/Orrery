- **peers:** when a delegated step ends, the other daemon no longer keeps listing the parent's agents
  as if they were still there, also when the step is cancelled or runs out of time. Two steps
  delegated side by side to one daemon no longer cut each other off from the conversation.
