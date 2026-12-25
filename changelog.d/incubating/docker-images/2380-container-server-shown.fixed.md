- **protocol, daemon, app:** The app shows that a server runs from Orrery's container image (#2380, protocol 2.183):
  its image and digest, and that you update it by pulling a newer image. The daemon had withheld this
  from every client. `hello` now carries an optional `reads`, the protocol whose replies the client can
  parse; older daemons ignore it. Both the app and the server need this version.
