- **protocol, daemon, cli, app:** Linked daemons for the coordinator, protocol 2.89 (#1898, incubating
  flag `coordinator`; landed after 2.92-2.99, so clients find it by `hello.methods`, not the minor). `coordinator.linkedDaemons` names `remotes[]` entries enrolled for the
  coordinator; `coordinator.daemons.list`, the coordinator's `list_daemons` tool and `orrery
  coordinator daemons` list this daemon and each linked one with its link, whether it answered just
  now, when it was last heard, its protocol, when its credential expires and the read tools it
  offers (fewer on an older release). A linked daemon is read over its pinned route with the
  read-only coordinator credential it issued, under its own checks; one that is not enrolled, whose
  route or workspace changed, or whose credential is missing or expired is refused before any
  credential is sent, and a lost connection makes it unreachable. A coordinator credential now has
  an expiry set at issue (90 days). `coordinator` joins the enrollment purposes (2.95): `remotes.enroll`
  takes `purpose: "coordinator"`, `remotes.list` rows show it under `purposes`, and Settings > Remote daemons offers Enroll for the
  coordinator. The outside MCP `list_daemons` tool is unchanged.
