- **protocol:** The operator reads a coordinator needs (protocol 2.84, behind the experimental
  `coordinator` flag): a `status` filter on the runs page, open inputs across every run the
  caller can see, and the `agents`, `plans`, `planItems` and `schedule` collections. The MCP
  operator adds `list_daemons` (this daemon only for now), `list_agents`, `get_plan`,
  `get_schedule`, `get_workflow_draft` and `get_dry_run_report`, each offered only when the daemon
  advertises it and the credential allows it.
