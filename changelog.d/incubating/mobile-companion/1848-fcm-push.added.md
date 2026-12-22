- **daemon:** Attention alerts can reach an Android phone through Firebase Cloud Messaging
  (#1848). `mobile.pushRegister` takes `{ provider: "fcm", token, topic }` beside the APNs
  address, through the same outbox, journal, dedupe, expiry and backoff; an address stored before
  this reads as APNs. `devices.list` push health names the address's `provider`, which service
  accepted the last alert (`acceptedBy`: accepted, not delivered), and `lastErrorReason:
  provider-not-configured` when the relay has no key for that service, or
  `provider-rejected-config` when the service refused the relay's project, credentials or topic;
  only a token the service names as gone deletes the address. Off behind the
  `mobile-companion` flag.
- **tools:** The push relay Worker sends FCM alerts as data-only HTTP v1 messages with the same
  fixed fields, using an OAuth2 access token it mints from its `FCM_SERVICE_ACCOUNT_JSON` secret
  (an RS256 grant signed with WebCrypto, cached until shortly before it expires). Without that
  secret, FCM requests answer a typed `provider-not-configured` and APNs is unaffected.
