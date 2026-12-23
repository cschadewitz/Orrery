- **docs:** Agent-designed views (experimental flag `agent-ui`) are documented (#1978).
  `docs/AGENT-UI.md` says what a view spec is, how a view is proposed, revised and kept, and
  what the security model does and does not cover; its tables of components, data sources,
  fields, limits, issue codes and grants are generated from the registries and held to them by
  a test. `docs/daemon-security.md` says who may propose and who may keep, and that the legacy
  `ui.write` grants nothing; `docs/mcp-operator.md` lists the five tools and the `orrery ui`
  commands; `docs/design/100-agent-designed-views.md` is the Views surface as built. A handoff
  note beside the fixtures (`packages/protocol/fixtures/agent-ui-v1/MOBILE.md`) says what a
  phone could draw of a view and which fields a device projection would have to withhold.
