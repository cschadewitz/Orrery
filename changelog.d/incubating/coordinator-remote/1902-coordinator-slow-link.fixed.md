- **cli:** `orrery coordinator daemons` waits for a linked daemon that is asleep or off the network, and
  lists it as unreachable. It gave up after two seconds and said this daemon had stopped answering
  (#1902).
- **daemon:** The app relay works with `peer-collaboration` on. The relay's credential then carried one
  grant more than the coordinator's daemon accepts, and the relay was refused (#1902).
