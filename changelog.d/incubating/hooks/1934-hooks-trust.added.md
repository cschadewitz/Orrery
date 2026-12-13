- **store, daemon, cli:** Hooks need trust before they run (#1934, tracking #1950; incubating flag
  `hooks`). Trusting a hook records the SHA-256 trust hash of its definition and program in
  `<store>/hooks/trust.json` (journal before commit, files and directory flushed), copies the
  program's bytes to an owner-only `<store>/hooks/pinned/<sha256>` that is always what runs, and
  records the interpreter's absolute path. Every check re-reads the store, re-digests the original
  and the pinned copy, so an edit to the original ends trust, a swap after the check cannot change
  what runs, and a revocation reaches every run at its next hook call. Untrusted hooks are logged
  as attention items each time a configuration is loaded. The new `hooks.trust` permission is in
  the owner preset only with the flag on and is stored apart (`hookPermissions`) so older releases
  still read the credentials file. Trust is only ever an explicit, reviewed act, never a side
  effect of saving or applying a configuration: `orrery hooks pending` and `orrery hooks trust
  <ref>` show each hook's definition digest, program path and digest and interpreter, and
  `orrery hooks trust <ref> --definition <digest> --program <digest> --interpreter <path>` trusts
  exactly that, refused if the definition or program bytes changed since; `orrery hooks revoke
  <ref>` ends trust. Both act on the store as the workspace owner. Each act is audited with ids and digests only. Windows needs the packaged
  native boundary for the store's privacy and is refused without it. Nothing runs a hook yet.
