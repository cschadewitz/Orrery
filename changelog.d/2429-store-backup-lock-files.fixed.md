- **store:** the backup Orrery takes before it changes a store's format, and a store converted to
  SQLite, now keep agents' own files and folders under `work/` and `program/` whose names end in
  `.lock`, such as `Cargo.lock` or a work item called `bump-yarn.lock`. They were left out as if they
  were Orrery's locks. The original store always kept them.
