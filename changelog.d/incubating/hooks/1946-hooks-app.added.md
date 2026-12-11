- **app:** Settings › Hooks lists every hook the daemon declares, grouped by event, with its scope,
  handler kind, a trust chip and its last delivery (state, attempts, fixed reason code, run and
  step), behind the incubating `hooks` flag (#1946, tracking #1950). Trust is two steps: **Review
  trust** shows the definition digest, the program's path and digest and the interpreter, and
  **Trust exactly this** sends those digests back; a hook that changed in between is refused
  `REVISION_STALE` and the row asks for a new review. **Revoke** confirms on the row, and a failed
  last delivery with an attempt left can be retried. Trust, Revoke and Retry carry the connection
  their row or review was read under, and the app refuses one sent after a switch to another daemon
  or a new grant instead of acting on the current daemon. Each act is shown only when the daemon lists
  its method and speaks the protocol minor that added it, so a caller without the owner's
  `hooks.trust` permission, a `--read-only` daemon and an older daemon see the hooks without the
  controls, with a sentence saying why; `hooks.test` is not run from the app, and the page says
  whether the daemon offers it. Attention raises one item while an enabled, counted hook is not
  trusted. The run timeline names `hook.ran` rows, a permission decision or ask a hook made
  stricter, prompt context a gate added, and a step or run a hook gate blocked or refused, by ids
  and fixed codes only, and a permission card names the hooks that turned an allow into its ask.
  Nothing a hook wrote, and no command, environment or address, is ever shown. With the flag off
  the daemon lists none of the methods and the app shows nothing of hooks.
