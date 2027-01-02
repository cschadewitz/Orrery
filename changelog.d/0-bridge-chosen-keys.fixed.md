- **peers:** Agents of a step that another daemon runs (experimental `peer-collaboration`) could lose messages
  because of a key that one agent had chosen for its own. Such a key no longer counts as the delegation bridge's. A
  message to two agents at the other end now reaches both, where one of them was missed before.
