- **app:** The signed Windows build now records which files its installer lays down (an
  installed identity) in the update feed's channel files, and the update test checks that
  real installs match it (#995). The app reads it for the incubating `update-go-back` flag,
  which stays off.
