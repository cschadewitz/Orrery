- **app:** An update supervisor for Windows (#995): a small script, run under Windows' own
  PowerShell, that holds and re-checks the update's installer, runs it and records the
  installation as complete only when it exits successfully. It is built and tested on Windows
  but not wired in; everything stays off behind the incubating `update-go-back` flag.
