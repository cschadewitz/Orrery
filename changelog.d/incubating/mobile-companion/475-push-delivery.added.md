- **daemon:** Attention alerts can reach a phone (#475): a `mobile.push` config section picks the
  provider `orrery serve` sends through. `relay` posts the fixed template's numbers to a
  push-only relay Worker that holds the APNs key, with a relay credential read from a file;
  `apns` signs and calls APNs from the daemon with a `.p8` key file. Secrets are named by file,
  never written in the config. Off behind the `mobile-companion` flag.
- **tools:** The push relay Worker (`tools/deploy/push-relay`) and its deploy workflow: it accepts
  only the fixed alert templates from a known daemon, refuses a body over 2048 bytes before
  reading it all, limits each device token, signs the APNs provider token with its own key, and
  deploys only once the owner sets `PUSH_RELAY_DEPLOY_ENABLED` and its secrets.
