- **protocol, mcp, cli:** With the `agent-ui` flag on, an agent can propose a view through the
  shared operator tool registry (#1973, protocol 2.144): `get_ui_catalog`, `validate_ui_view`,
  `list_ui_views`, `get_ui_view` and `propose_ui_view`, offered over MCP only when the daemon
  lists their methods. A proposal is a draft, or a revision that waits: it never changes the
  revision a person sees. Give the agent a credential with `ui.read` and `ui.propose` only:
  the daemon records its proposals as agent-authored from that credential, with the route it
  verified, and refuses it every decision about a view. `propose_ui_view` is not offered on a
  credential that holds `ui.manage`, the person's own. No tool keeps, activates, pins, renames
  or deletes a view, writes or resolves a comment, or reads the data a view shows. A view
  summary carries the coordinator thread its newest revision came from when the daemon's own
  gateway saved it, and `ui.views.list` can filter by it; no request names a thread.
  `orrery ui catalog`, `validate`, `list`, `show`, `save` and `delete` do the same from a
  terminal with the credential it presents; `validate` and `save` exit 1 with the path and code
  of each issue.
