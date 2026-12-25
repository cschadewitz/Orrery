- **engine:** A dry run now records the result of a typed (`output`), code review (`review`) or
  command (`command`) step, so the steps that read it are reached (#1809). The result is a
  placeholder, shaped by `output.schema` for a typed step, or the text a caller of
  `workflowDrafts.dryRun` gives in the step's `artifacts` fixture under the result's name.
