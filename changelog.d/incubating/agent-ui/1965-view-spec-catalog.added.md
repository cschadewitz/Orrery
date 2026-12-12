- **protocol:** Agent-designed UI has its contract (#1965, protocol 2.140): view spec v1, a
  catalog of ten components and twelve read-only data sources, and a validator with size and
  depth limits that refuses code, markup, styles, URLs and hidden characters. Behind the
  `agent-ui` flag a daemon answers `ui.catalog` and `ui.views.validate` under a new permission,
  `ui.read`, which the owner preset gets only while the flag is on. Nothing draws a view yet.
