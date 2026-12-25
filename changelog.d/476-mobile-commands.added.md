- **daemon:** A paired phone can cancel runs, each cancel confirmed on the phone (#476, protocol
  2.124). Gate answers stay on the desktop: the `answer` kind is served, but every gate answer
  from a phone is refused `not-available`, with no option ids and no nonce, until a phone-safe
  gate format (canonical wording and decision context the daemon can verify, no raw author
  text) exists; that format is being designed. The rule is one predicate, `phoneSafeGate`. The
  owner enables commands per device with `devices.setPolicy` (`mode: "commands"`); a device can
  never enable them for itself. `mobile.catalog`, `mobile.commandPrepare`,
  `mobile.commandSubmit` and `mobile.commandGet` serve them. Every submission carries a
  signature by the confirmation key the phone registered at pairing, over the exact command and
  a nonce from the daemon, and is refused if what was shown has changed since. A resubmission
  returns the original receipt and never applies the command twice. A command is authorized by
  the device's own credential alone: the owner's policy gives it exactly the grant its command
  kind needs, within the device's scope, checked again under the run's lease, and no other
  credential of the person is consulted. It is recorded with the enrollment and `via: "mobile"`.
  Starting a workflow from a phone is not available: `launch` is reserved and refused. One
  enrollment is held to 30 preparations and 10 submissions a minute. Off behind the
  `mobile-companion` flag.
