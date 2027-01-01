- **agents:** a permission rule for one file no longer allows a call that also names another. After
  "always" on moving `a.md` to `b.md`, moving `b.md` out of the workspace was allowed without
  asking. Each file a call names is now decided, and the strictest answer stands. Rules already saved
  keep working for the files they name.
