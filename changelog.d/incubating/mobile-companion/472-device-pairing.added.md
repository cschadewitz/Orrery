- **daemon:** Pair a phone with the daemon and revoke it (#472, protocol 2.120): the
  `devices.*` methods under the new owner-only permission `devices.manage`, a device registry in
  `auth/devices.json`, and device credentials that can call the pairing methods and nothing
  else. Pairing needs a confirmation code on the desktop before any device credential exists.
  Off behind the `mobile-companion` flag.
- **cli:** `orrery devices [list | revoke <enrollmentId>]` lists paired devices and revokes one,
  also while the daemon is stopped. Off behind the `mobile-companion` flag.
