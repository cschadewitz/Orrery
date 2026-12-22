- **daemon:** A paired phone can answer durable gates and cancel runs, each confirmed on the
  phone (#476, protocol 2.124). The owner enables it per device with `devices.setPolicy`
  (`mode: "commands"`); a device can never enable it for itself. `mobile.catalog`,
  `mobile.commandPrepare`, `mobile.commandSubmit` and `mobile.commandGet` serve it. Every
  submission carries a signature by the confirmation key the phone registered at pairing, over
  the exact command and a nonce from the daemon, and is refused if what was shown has changed
  since. A resubmission returns the original receipt and never applies the command twice. A
  command is authorized by the device's own credential alone: the owner's policy gives it
  exactly the grant answer and cancel need, within the device's scope, checked again under the
  run's lease, and no other credential of the person is consulted. It is recorded with the
  enrollment and `via: "mobile"`. Starting a workflow from a phone is not available: `launch`
  is reserved and refused. One enrollment is held to 30 preparations and 10 submissions a
  minute. Off behind the `mobile-companion` flag.
