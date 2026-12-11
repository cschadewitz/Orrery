- **daemon:** A paired phone can answer durable gates, cancel runs and start workflows the owner
  listed, each confirmed on the phone (#476, protocol 2.124). The owner enables it per device
  with `devices.setPolicy` (`mode: "commands"`, with an optional pinned `launch` list); a device
  can never enable it for itself. `mobile.catalog`, `mobile.commandPrepare`,
  `mobile.commandSubmit` and `mobile.commandGet` serve it. Every submission carries a signature
  by the confirmation key the phone registered at pairing, over the exact command and a nonce
  from the daemon, and is refused if what was shown has changed since. A resubmission returns the
  original receipt and never applies the command twice. Commands act as the person, within the
  device's scope, only while that person still holds the permission, and are recorded with the
  enrollment and `via: "mobile"`. One enrollment is held to 30 preparations and 10 submissions a
  minute. Off behind the `mobile-companion` flag.
