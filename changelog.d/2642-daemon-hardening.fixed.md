- **daemon:** a template preview no longer holds up the daemon. Hiding tokens in a long text that
  only looks like the start of one took over ten seconds, and nothing else was answered meanwhile.
- **daemon:** turning a plain-language judge's `.inf` or `.nan` limit into an empty one, which means
  the default, takes `permissions.grant` like any other change to the judge.
- **daemon:** the config file and saved permissions are written through a temporary file with an
  unguessable name, so another account that can write to the folder cannot put a link in its place.
- **daemon:** saving the config or permissions keeps the file's own permissions. A file only its
  owner could read became readable by other accounts on the machine after a save.
- **daemon:** a workflow draft is no longer saved, or a layout read, through a `.drafts` or `.layout`
  folder that is a symlink. The editor says which folder it is, and shows the workflow read-only.
