- **app:** With the incubating `update-go-back` flag on, a Windows update's installer is now
  started by the update supervisor (#995), which re-checks it against the authenticated feed
  digest and the app's approved signer and records the installation as complete only when it
  exits successfully. Nothing acts on that record yet; the flag stays off by default.
