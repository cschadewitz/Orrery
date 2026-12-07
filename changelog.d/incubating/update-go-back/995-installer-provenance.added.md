- **app:** Windows records the authenticated digest of each update it downloads and checks
  (#995), the first part of going back by itself when an update cannot start. A version that
  later runs healthy marks its own record known-good; only that record may vouch for its
  installer. Nothing goes back yet; it is off behind the `update-go-back` flag.
