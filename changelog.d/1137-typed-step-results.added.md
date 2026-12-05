- **engine:** agent steps can ask for a typed result: `output.schema` (a JSON Schema) makes the
  agent's final answer JSON of that shape, which Orrery checks and records as a JSON artifact the
  next step reads. Only the experimental Claude Agent SDK driver can ask for one; on other agents
  the step is refused (#1137).
