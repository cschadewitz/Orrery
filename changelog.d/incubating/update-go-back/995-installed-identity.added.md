- **app:** Groundwork for recognizing a known-good Windows update (#995): the go-back record id
  is bound to the installer launch only when preparation finished in time, and an update's
  provenance now records the build's installed identity (a manifest of its installed files),
  which promotion checks against the running app. Promotion still needs a trusted completion
  record that nothing produces yet; all of it is off behind the `update-go-back` flag.
