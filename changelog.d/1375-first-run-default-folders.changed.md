- **app:** Desktop first-run now registers the default `workflows/` and `templates/` folders
  beside the sample workflow and creates them empty, so a workflow or prompt template saved
  there is loaded the next time the daemon starts, with no edit to the path lists. Workspaces
  set up by an earlier version keep reopening unchanged.
