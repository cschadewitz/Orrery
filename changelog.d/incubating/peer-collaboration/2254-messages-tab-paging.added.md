- **app:** the Messages tab reads past its first 200 messages (#2254): **Show more** reads the
  next 200 along the daemon's cursor, the live region says how many more are shown, and a later
  change re-reads every page shown. From protocol 2.166 the daemon's `peers.messages.list` cursor
  names the last message a page handed out instead of a row count, so a message written or
  settled between two pages neither repeats nor skips one, and the tab never shows a message
  twice. A stream of changes no longer holds back a re-read or **Show more**, and every change of
  filter starts again at one page. An expired delivery says it expired before delivery was
  confirmed.
