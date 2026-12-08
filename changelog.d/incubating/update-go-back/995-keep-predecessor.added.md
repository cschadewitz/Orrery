- **app:** Before a Windows update installs (#995), the app keeps a private copy of its own
  installer when it matches the version's known-good digest, writes a go-back record for the
  new version's first start, and writes a launch receipt for the exact installer it launches.
  Off behind the `update-go-back` flag; nothing goes back yet.
