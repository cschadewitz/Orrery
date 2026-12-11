- **protocol, mcp, cli:** With the `agent-ui` flag on, an agent can propose a view through the
  shared operator tool registry (#1973, protocol 2.144): `get_ui_catalog`, `validate_ui_view`,
  `list_ui_views`, `get_ui_view` and `propose_ui_view`, offered over MCP only when the daemon
  lists their methods. A proposal is a draft, or a revision that waits: it never changes the
  revision a person sees, and it is always recorded as agent-authored, with how it arrived
  (`via`). No tool keeps, activates, pins, renames or deletes a view, writes or resolves a
  comment, or reads the data a view shows. A view summary carries the thread its newest agent
  revision came from, and `ui.views.list` can filter by it. `orrery ui catalog`, `validate`,
  `list`, `show`, `save` and `delete` do the same from a terminal as the person; `validate` and
  `save` exit 1 with the path and code of each issue.
