- **app:** Open, save, copy and drag out a file of a run (#2542). **Save** puts it in Downloads under a
  free name and never replaces a file; **Save as…** asks where. A disk without hard links, as
  many USB sticks are, takes no new file, only one that replaces a file you chose. **Open** gives the system's program a
  read-only copy, for pictures but not SVG, audio, video, PDF, text, Markdown, CSV, JSON and office files
  without macros. Any other file, a CSV with formulas included, can only be saved. A PNG or JPEG can be
  copied as a picture. On Windows and macOS each copy carries the system's mark for files from the
  internet, and is not opened without it. What takes over a second shows its bytes and **Cancel** in the
  status bar. Copies that were opened or dragged are deleted after a day. Off behind the `remote-files`
  flag.
