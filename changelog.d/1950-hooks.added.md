- **hooks:** Hooks are a new experimental feature, off by default (#1950). An owner turns them on for
  one daemon with `experimental: { hooks: true }` in `orrery.config.yaml` (read when the daemon
  starts), or `ORRERY_EXPERIMENTAL=hooks`. A hook is a program or an HTTPS request the owner
  configures that Orrery runs at its own lifecycle points. The guide is `docs/hooks.md`.
- **hooks:** Most hooks observe: runs, steps, agent sessions, tool calls, permission decisions,
  asks, artifacts, plan and memory changes, remotes and the daemon itself. Observe deliveries are
  journaled under the store and delivered at least once, with a stable delivery id, retries and
  recovery after a restart.
- **hooks:** At seven gates a hook may make Orrery's decision stricter, never looser: `run.admit`,
  `step.pre`, `prompt.pre`, `tool.pre`, `permission.request`, `step.completing` and
  `memory.admitting`. No decision can allow anything: a hook that succeeds without one adds no
  restriction, and an ask or a deny Orrery already reached stays. A hook that is untrusted, fails or
  times out takes its gate's failure outcome instead: `tool.pre` always denies,
  `permission.request` leaves the ask for the person, and the other gates block, fail or hold unless
  the hook sets `onFailure: continue`. Which tool calls a hook sees depends on the agent's route.
- **hooks:** A hook runs only after the owner trusts exactly the definition and program they
  reviewed, by digest, and Orrery runs its own pinned copy. An edit to either ends that trust.
  Trusting is a separate act: saving or applying a configuration never does it. The new
  `hooks.trust` permission belongs to the owner preset only.
- **hooks:** Command hooks run on the daemon's host with the daemon's own account, outside any agent
  sandbox. Their answers count only on a Linux host with bubblewrap; on Windows and macOS they are
  refused. `http` hooks post only to addresses in `hooks.http.allowedUrls` (none by default), over
  `https` except to loopback, and can be signed. The `mcp` and `orrery` handler kinds can be declared
  but are not available in `orrery serve` yet: their deliveries are skipped, and a gate counts them
  as failed.
- **hooks:** What a hook receives is redacted and bounded. Prompts and tool output go as a length and
  a digest unless the hook sets `payload: full`.
- **core:** Hooks are declared under `hooks:` in `orrery.config.yaml`, in a workflow or on its
  top-level nodes. A configuration with hooks declares `version: 3` and a workflow with hooks carries
  `capabilities: { hooks: true }`, so a release without hooks refuses the file instead of running it
  without its gates.
- **cli:** `orrery hooks` lists, shows, reviews, trusts, revokes, tests and validates hooks and shows
  their deliveries. `orrery hooks test` runs the real program, which may have external effects.
- **app:** Settings › Hooks lists the daemon's hooks with their trust and last delivery, and lets the
  owner review, trust, revoke and retry. The run timeline and permission cards name the hooks that
  made a decision stricter.
- **protocol:** Protocol 2.130 to 2.135 add the hook methods (`hooks.list`, `hooks.get`,
  `hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.list`, `hooks.deliveries.retry`),
  the `hooks.changed` notification, the `hook.ran` event and the codes `HOOK_UNTRUSTED`,
  `HOOK_REFUSED` and `HOOK_BLOCKED`. With the flag off none is offered.
- **engine:** Plugins get the same lifecycle events and gates through `api.lifecycle.on` and
  `api.lifecycle.gate` while the `hooks` flag is on.
- **store:** A note a hook holds back is kept as a `memory.held` record in the memory journal. A
  release from before this one refuses a journal that has one rather than admit the note.
