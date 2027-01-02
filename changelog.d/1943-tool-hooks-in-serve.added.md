- **cli:** Hooks can call a tool. An `mcp` hook starts a server from the `capabilities` catalog and
  calls one of its tools, and an `orrery` hook reads from Orrery or cancels the run that triggered
  it. Before, the configuration accepted both kinds but the server never ran them. Each call uses
  one current credential of the person who trusted the hook, and that credential must itself be
  allowed to trust hooks. Changing the definition of an `mcp` hook's server ends trust in the hook
  until it is trusted again. Hooks remain experimental (#1943).
