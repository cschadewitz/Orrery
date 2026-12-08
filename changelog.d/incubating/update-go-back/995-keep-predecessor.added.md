- **app:** Groundwork for keeping a Windows update's predecessor (#995): a bounded step that
  keeps a private copy of the app's own installer when it matches the version's known-good
  digest and writes a go-back record, and a launch receipt for the exact installer launched.
  The predecessor step is not wired yet; all of it is off behind the `update-go-back` flag.
