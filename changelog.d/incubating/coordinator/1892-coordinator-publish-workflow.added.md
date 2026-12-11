- **daemon, app:** The coordinator can ask to publish a workflow draft (#1892, incubating flag
  `coordinator`): `publish_workflow_draft` is an always-asked action that no draft approval or
  mandate covers. The daemon reviews the person's draft itself before proposing it and stores that
  review with the action, so the approval card shows the exact diff and the approval binds it.
  Publishing runs as the person and is refused, with nothing written, if the draft, the workflow
  file or its templates changed since that review, if the draft was discarded and made again, or if
  the person may no longer publish. A new configuration generation is then active; runs already
  admitted keep the version and generation they captured.
