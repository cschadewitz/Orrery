- **daemon, protocol:** Read any file in a run's workspace as bytes (#2539, protocol 2.195, incubating
  flag `remote-files`): `files.stat` and `files.read` take a ref of a run and a path, on the daemon's
  own host or an SSH host. It needs the new permission `files.read`, which new owner, operator and
  client credentials get while the flag is on; an existing one has to be issued again. A path outside
  the workspace, a link out of it, Orrery's own files and a path with nothing there are all refused in
  the same words. The file is copied whole before it is sent, with the run's protected values
  redacted, and every read is in the audit log. Only where the host is Linux, and over SSH has
  `python3`: on any other, every path is answered `NOT_SUPPORTED`.
