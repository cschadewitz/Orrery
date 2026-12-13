- **core:** Hooks can be declared (#1933, tracking #1950; incubating flag `hooks`): `hooks:` in
  `orrery.config.yaml` (`sources`, `limits`, `http.allowedUrls`, `list`), at the top of a workflow
  and on its top-level nodes. A configuration with hooks declares `version: 3` and a workflow with
  hooks carries `capabilities: { hooks: true }`, so releases without hooks refuse the file rather
  than run without its gates; with the flag off this release refuses both and names the flag.
  Validation refuses events a scope never sees, duplicate ids, secret references not readable on
  the daemon's host, and a program or interpreter whose real path (links and `..` resolved, on
  Linux and Windows) lies inside a workspace, worktree root or agent write path. The trust hash is
  the SHA-256 of canonical JSON over the definition and its program's digest. Hooks are part of the
  configuration generation: an applied edit reaches later runs only. `orrery validate` names each
  invalid hook by its path, such as `hooks.list[2].match.tool`, and prints no value from the file.
  Nothing runs a hook yet.
