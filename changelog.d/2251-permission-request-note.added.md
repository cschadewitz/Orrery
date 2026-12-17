- **protocol:** Protocol 2.163 adds `context.hookNotes` to a permission ask (#2251). It carries the
  note each `permission.request` hook answered `continue` with: the hook's reference and id and its
  text, redacted of the run's secrets, at most 500 UTF-16 units and 8 notes. A note comes only from
  an answer that was taken. A denied ask or a failed hook carries none.
- **app:** A permission card shows those notes, each labelled as the hook's own words.
