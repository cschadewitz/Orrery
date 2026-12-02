- **core:** Project memory has a model (#1387): typed entries with sources, trust, a level on
  the promotion ladder and a scope on two axes (owner: shared or one user; place: everywhere, a
  project or a repository), a journal of every change, and one filter that decides which entries
  a session may read. Nothing uses it yet; it is off behind the `project-memory` flag.
