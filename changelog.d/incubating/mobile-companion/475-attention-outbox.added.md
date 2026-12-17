- **daemon:** An attention outbox for paired phones (#475, protocol 2.123): a phone registers a
  push address with `mobile.pushRegister` (and removes it with `mobile.pushUnregister`), which
  writes only `auth/device-push.json` and grants nothing. The daemon decides from what waits in
  the device's scope which alerts are due (a permission ask at once, a gate after a minute, a
  failed run once), records each before sending, rechecks the device's authority, address and items right before
  the provider is called, and sends one fixed alert that holds only the waiting count and a
  random hint (or, for a failed run with nothing waiting, a count-free failure alert). `devices.list` shows each device's push health. Only a test
  provider ships; nothing reaches a phone yet. Off behind the `mobile-companion` flag.
