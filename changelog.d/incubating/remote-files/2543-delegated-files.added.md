- **daemon:** Files come back from a delegated run (#2543, incubating flag `remote-files`, on at both
  daemons). Binary artifacts are delivered to the step that asked for them, by the hash the worker
  recorded, and go on where they stopped after a dropped connection. The pictures and recordings the
  worker's agents returned are copied into the parent's store. A file in the workspace of a delegated
  step can be read through the parent, which searches it for its own run's protected values too; this
  needs `files.read` at the worker, so run `orrery remote enroll <id> --issue` again with the flag on
  there. A worker that is older or has the flag off sends text as before.
