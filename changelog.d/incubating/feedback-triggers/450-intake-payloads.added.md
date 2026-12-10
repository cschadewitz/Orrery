- **store:** Protected payloads for the intake journal (#450): reviewer text is kept out of the
  journal in authenticated, encrypted, owner-only, write-once records named by their content
  digest and verified against it on read, at most 64 KiB each. The payload is synced before the
  record that names it, and the checkpoint is written last; kill-point tests in a child process
  cover each boundary. Nothing writes them yet.
