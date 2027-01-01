- **agents:** more saved "allow" rules that are as good as "allow everything" are ignored: a title
  pattern that asks for no particular text, such as `.`, and a path prefix that covers a whole disk or
  home folder, such as `/`. Orrery never writes such rules itself. The permissions panel marks them.
- **agents:** a saved "allow" that names only a title no longer covers files outside the workspace.
  Write a rule like that in `orrery.config.yaml`, or name the path.
