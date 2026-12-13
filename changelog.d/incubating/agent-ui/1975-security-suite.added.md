- **protocol, daemon, mcp:** With the `agent-ui` flag on, a view has a render budget (#1975): it
  may draw at most 1000 rows over all its components (`UI_LIMITS.drawnRows`), and one that may
  draw more is refused with the new issue code `too-many-rows`. A reader now takes any
  well-formed issue code, so later minors can add one. `validate_ui_view` and `propose_ui_view`
  accept a command of 72 KiB, so the largest spec the validator accepts can be proposed over
  MCP on stdio (an HTTP request body stays at 64 KiB). The claims of the security model are held by tests over hostile fixtures
  (`packages/protocol/fixtures/agent-ui-v1/hostile/`): injection, spoofing, hostile specs,
  load, the access matrix, and what a credential that may only propose is refused at the daemon; `docs/AGENT-UI-SECURITY.md` says what each proves and what is not
  covered.
