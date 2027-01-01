- **daemon:** A paired phone can follow the daemon and keep its credential (#472, protocol
  2.122). `mobile.watch`, over the socket, starts a feed of `mobile.invalidated` notifications
  that say which collection or run to reread, at most once per collection and run per second,
  and only for runs within the device's scope. `mobile.renew` replaces the device credential for
  another 30 days against a signature by the enrolled device key, so a copied token cannot renew
  itself. One enrollment is held to 120 reads a minute, 20 of them artifact reads, and one
  socket; a call past a limit answers `MOBILE_RATE_LIMITED`. Off behind the `mobile-companion`
  flag.
