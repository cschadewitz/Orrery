- **protocol:** 2.38. The draft operation `setWorkflow` also takes the workflow's `vars`, `inputs`
  and `inputSchema` (each the whole new value, merged so comments beside unchanged parts survive;
  `null` removes it), and a workflow draft lists `customNodeTypes`: the `custom:*` node types the
  active configuration has an executor for.
- **app:** The workflow editor builds what Launch work asks for. With nothing selected, the
  inspector edits each launch input's name, type, required, default and help, the policy for
  other launch vars, and the workflow's variables; constraints it has no control for are kept,
  and a problem with an input shows on its field before publish. Registered custom node types
  appear in the palette and a node's type menu.
- **daemon:** A wrong field on a built-in step is reported on that field (`nodes.build.produces`)
  instead of on the step's type, and a misspelt type says it is not a node type.
