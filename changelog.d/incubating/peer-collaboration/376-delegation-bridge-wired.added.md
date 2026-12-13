- **daemon:** The delegation bridge is wired: a step whose agent delegates to another daemon and
  whose node selects a collaboration group is admitted there with the `collaboration` admit field,
  and its delegating session runs the bridge on every poll, both ways. A dropped link, or a new
  session that recovers the step from its delegation receipt, picks the bridge up again. A mirror
  whose participant went away or changed grant is closed before anything is forwarded through it;
  a participant whose step ended still has what it sent before then forwarded. A daemon lists
  `collaboration` in `hello.admitFields` only with peer collaboration on and its peer service
  running; a collaborating step is refused before anything is admitted on a remote that does not
  list it. The remote serves the bridge only for a run admitted into the group, and only to the
  workspace that admission named. Off behind `peer-collaboration`.
