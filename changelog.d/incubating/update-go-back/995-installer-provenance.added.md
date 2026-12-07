- **app:** The groundwork for Windows going back by itself when an update cannot start (#995):
  a record of each update's authenticated digest, an install receipt for the exact installer
  launched, and a known-good promotion that needs all three of those and the installer's own
  cache copy to name the same bytes. Nothing calls it yet; it is off behind the
  `update-go-back` flag.
