- **app:** Config › Remote daemons adds a remote from your tailnet (#1229): pick the machine, and
  **Add to configuration** puts its `remotes:` entry into the draft, filled from the machine and
  from a saved profile for it, optionally adding it to an existing pool (#1237), to review, save
  and apply like any other change; no YAML to copy. **Use the keys your tailnet advertises**
  enrolls it as `orca-cli remote enroll --tailnet` does: the app reads the advertised host keys
  when you enroll, refuses a machine that is not on your tailnet, shared in from another one or
  without Tailscale SSH, and the daemon refuses a server that presents any other key.
- **daemon/app:** Enrolling a remote from Config › Remote daemons is held to the remote you
  reviewed (#1229): the form reads it with `remotes.binding`, and `remotes.enroll` refuses,
  without contacting the host or touching its credential, when its entry, credential or pinned
  keys changed since.
