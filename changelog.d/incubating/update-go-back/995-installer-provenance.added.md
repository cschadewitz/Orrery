- **app:** The groundwork for Windows going back by itself when an update cannot start (#995):
  a record of each update's authenticated digest and a launch receipt for the exact installer
  launched. Promoting a version to a rollback target also needs an installation completion
  record, which nothing produces yet, so it always refuses. Nothing calls any of it; it is off
  behind the `update-go-back` flag.
