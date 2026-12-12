- **daemon:** A coordinator thread can preflight a launch before it proposes `start_workflow` or
  `submit_request`, look up its own admission by id, read the configuration status and the launch
  choices, and read the draft an approval in the thread covers (`preflight_launch`,
  `get_admission`, `get_configuration_status`, `list_launch_choices`, `get_workflow_draft`). Each is
  a read made as the thread's owner, narrowed to the coordinator's reads plus that read's own grant
  (`runs.start` or `config.read`), offered only while the owner's credential holds it, and made on
  this daemon only. `get_daemon_resources` stays unoffered: host telemetry is outside the
  coordinator's reads.
