- **store:** Protected payloads for the intake journal (#450): reviewer text is kept out of the
  journal in authenticated, encrypted, owner-only, write-once records named by their content
  digest, at most 64 KiB each. A payload is read only for the journal event that names it: the
reference must be that event's repository and digest, and what is read must be that event's
feedback (kind, id, review state, parent review), which the write also checks. The payload is synced before the
  record that names it, and the checkpoint is written last; kill-point tests in a child process
  cover each boundary. Nothing writes them yet.
