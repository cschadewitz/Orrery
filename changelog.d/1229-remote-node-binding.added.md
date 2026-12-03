- **daemon/cli/app:** A `remotes:` entry can be bound to a machine on your tailnet with
  `tailnet: { node: <stable node ID> }` (#1229): delegation and enrollment dial that node's current
  Tailscale address at each connect, so a rename or new address keeps working, and a node that
  left, is offline or whose name now belongs to another machine is refused instead of dialled by
  name. The binding is part of the enrolled route (enroll again after binding), is never combined
  with `jump:`, and `orca-cli remote enroll --tailnet` reads the advertised keys of the bound node.
  The zero-touch setup's `--join` and the app's **Add from your tailnet** write it, and bind an
  entry they wrote earlier without it.
- **protocol 2.21:** `remotes.tailnetBinding` (`config.read`, `tailnet-hosts` only) answers
  `remotes.binding`'s review plus the node a remote is bound to, so the app's **Use the keys your
  tailnet advertises** reads keys for that node only (#1229). A daemon refuses a bound remote
  through `remotes.binding` and through `remotes.enroll` without a reviewed binding (reason
  `tailnet-bound`), so an older app cannot enroll a remote whose binding it cannot see.
