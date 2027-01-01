# Push relay Worker

A Cloudflare Worker that sends the mobile companion's attention alerts to APNs (#475) and to
Firebase Cloud Messaging (#1848). It holds the APNs auth key and the FCM service-account key, so a
daemon needs neither: a daemon holds only a relay credential.

It accepts one request, `POST /v1/push` with `Authorization: Bearer <relay token>`:

```json
{ "token": "<device token>", "environment": "production", "template": "attention-waiting",
  "count": 2, "badge": 2, "collapseKey": "orrery-attention",
  "expiresAt": "2026-12-10T13:00:00.000Z", "hint": "<22-character hint id>" }
```

An Android phone's alert names its service and has no environment; the token is an FCM
registration token (base64url and `:`, 100 to 1024 characters):

```json
{ "provider": "fcm", "token": "<FCM registration token>", "template": "attention-waiting",
  "count": 2, "badge": 2, "collapseKey": "orrery-attention",
  "expiresAt": "2026-12-10T13:00:00.000Z", "hint": "<22-character hint id>" }
```

`template` is `attention-waiting`, with `count` and `badge` equal and one or more, or
`attention-failed` (a failed run and nothing waiting), with `count` and `badge` both 0, which
renders the count-free `ATTENTION_FAILED` alert. It renders the fixed payload
(`MobilePushPayloadSchema` in `packages/protocol/src/mobile-push.ts`) and refuses anything else
with 400: another member, another template, text where a number or hint goes, a count that does
not fit the template, an expired alert or one more than a day ahead. No text a daemon chooses can
reach a phone through it. Each device token gets at most 20 alerts a minute. Nothing is logged;
keep Workers observability off.

The body is read as a stream of at most 2048 bytes. A larger declared `Content-Length`, or a
stream that passes 2048 bytes with no `Content-Length`, is cancelled and answered 413 before it
is parsed and before the rate limit, the provider token or APNs is touched.

Answers: 200 accepted by APNs or FCM (not delivered), 410 the device token is dead, 413 the body
is too large, 422 `{"status":"expired"}` the alert expired before it could be handed on, 429
rate limited, 502 any other upstream answer (retried by the daemon), 503 the relay is not set up,
401 an unknown daemon. The clock is read again right before the call to APNs or FCM, after the
rate limit and the provider token (a cold FCM token exchange can take seconds): an alert that
has expired by then is not sent and is answered 422, which the daemon records as expired, with
no address deleted and no retry for it. FCM's `ttl` is the whole seconds left at that read, and
none left is expired too. 410 is the only answer that makes the daemon delete
an address, and it is given only when the service positively names the token as gone: APNs 410,
or 400 `BadDeviceToken` or `Unregistered`; FCM a 404 whose `FcmError` is `UNREGISTERED`, or a 400
`INVALID_ARGUMENT` whose field violation is `message.token`. When the service refused this
relay's own setup instead (APNs `DeviceTokenNotForTopic`, as a wrong `APNS_TOPIC` gives for every
device; FCM `SENDER_ID_MISMATCH`, `THIRD_PARTY_AUTH_ERROR`, any other 401 or 403, or any other 404,
such as an unknown project), the answer is 503 `{"status":"provider-rejected","provider":...}`:
the daemon keeps every address, retries on its backoff and shows `provider-rejected-config` in
the device's push health, and the next send after the fix is accepted. When the secrets for the request's service are not
set, the 503 has the body `{"status":"provider-not-configured","provider":"apns"}` (or `"fcm"`),
and the daemon shows it in the device's push health; a relay with only the APNs key keeps
serving iPhones, and one with only the FCM key keeps serving Android phones.

**FCM.** The message goes to `https://fcm.googleapis.com/v1/projects/<project>/messages:send` as
a data-only message: no `notification` block, `android.priority` `HIGH`, a `ttl` that ends when
the alert expires (counted from just before the send), the shared collapse key, and the fixed fields as strings (`locKey`, `count`
for the waiting template only, `badge`, `threadId`, `category`, `h`; `MobilePushFcmDataSchema`
in `packages/protocol/src/mobile-push.ts`). The bearer is an OAuth2 access token: the Worker signs
an RS256 JWT with the service account's key (WebCrypto), exchanges it at
`https://oauth2.googleapis.com/token` for the `firebase.messaging` scope, and reuses it until
five minutes before it expires, or until FCM refuses it. The token endpoint is fixed; the
`token_uri` in the JSON is not used. FCM `UNREGISTERED`, a 404, `SENDER_ID_MISMATCH`, or
`INVALID_ARGUMENT` that names `message.token` answer 410, so the daemon deletes that address; a
429 answers 429; anything else, a timeout or an unreachable token endpoint answers 502. Each FCM
token gets the same 20 alerts a minute, counted apart from APNs tokens.

`worker.js` is the Worker; `tools/test/push-relay.test.js` holds it in Node against a fake APNs,
a fake FCM and a fake Google token endpoint that checks the grant's signature with a key made in
the test.

## Deployment

The maintainers deploy this Worker from a private infrastructure repository that vendors the exact
`worker.js` from here, pinned by commit and Git blob hash, the same way the update feed Worker
ships. Account details, the route and the Worker's secrets live only there. Its settings match
`wrangler.toml.example`: the `DEVICE_LIMIT` rate limit, `APNS_TOPIC`, observability off.

The Worker's secrets:

| Secret | Value |
| --- | --- |
| `APNS_KEY_ID` | the APNs auth key's id |
| `APNS_TEAM_ID` | the Apple developer team id |
| `APNS_KEY_P8` | the whole `.p8` file, PEM |
| `RELAY_TOKENS` | `{"<sha256 of a daemon's relay token>": {"name": "home-server"}}` |
| `FCM_SERVICE_ACCOUNT_JSON` | the whole service-account key JSON file (optional: without it, FCM requests answer `provider-not-configured`) |
| `FCM_PROJECT_ID` | optional; the Firebase project id when it is not the service account's own `project_id` |

And one optional variable, `FCM_PACKAGE_NAME`: the Android app's application id. When set, every
FCM message carries it as `restricted_package_name`, so it reaches only that app.

**The APNs key.** In the Apple developer account (the team in `docs/RELEASING.md`), create an
APNs auth key (Keys, Apple Push Notifications service) limited to the companion app,
`com.schadewitz.orrery.companion`, and download its `.p8` once; note its key id and the team id
(ten characters each). Do not reuse a key that can send for other apps: a relay holding a key
scoped to this one app can alert only this app's devices. The topic is the bundle id
(`APNS_TOPIC` in `wrangler.toml.example`). The same applies if you run your own relay: give it a
key scoped to the app it serves.

**A relay token per daemon.** Make one with
`node -e "console.log(require('crypto').randomBytes(32).toString('base64url'))"`. Put it in a file
on the daemon's host, readable only by the daemon's user. The Worker keeps only its SHA-256:
`printf %s "$TOKEN" | sha256sum`. Revoke a daemon by removing its entry.

## Provider custody

The provider keys are the project owner's, and live in one place.

- **APNs.** The owner's Apple developer team holds the APNs auth key, as above. The `.p8` is kept
  only as the relay's `APNS_KEY_P8` secret in the private infrastructure deployment environment,
  never in this repository, a daemon's config or a daemon host (except a host the owner chooses to
  run `provider: apns` on).
- **FCM.** The owner holds the Firebase project the Android app is registered in, and creates its
  service account. The service-account key JSON is kept only as the relay's
  `FCM_SERVICE_ACCOUNT_JSON` secret in the same private deployment environment, beside the APNs
  key: never in this repository, an issue, a daemon's config or a daemon host. No daemon can send
  to FCM directly.

**Making the FCM key.** In the owner's Firebase project (Project settings, Cloud Messaging), make
sure the Firebase Cloud Messaging API (V1) is enabled. In Google Cloud IAM for that project,
create a service account used only by this relay and grant it only the role that sends messages
(Firebase Cloud Messaging API Admin, `roles/firebasecloudmessaging.admin`), nothing project-wide.
Create one JSON key for it, put the whole file into the relay with
`npx wrangler secret put FCM_SERVICE_ACCOUNT_JSON` (or the private deployment's equivalent), and
delete the downloaded copy. Set `FCM_PACKAGE_NAME` to the Android app's application id.

**Rotating either key.** Create the new key first, replace the relay secret with it, confirm a
send is accepted (`devices.list` shows `lastAcceptedAt` with `acceptedBy` for that service), and
only then delete the old key (APNs: revoke it in the developer account; FCM: delete the old key
on the service account). Rotate at once, the same way, if a key may have leaked. A rotation
changes no daemon and no phone: their relay credentials and push tokens stay as they are. To
turn FCM off, delete `FCM_SERVICE_ACCOUNT_JSON`: Android devices then show
`provider-not-configured` in their health, and nothing is sent to them.

To run your own relay, copy `wrangler.toml.example` to `wrangler.toml`, run `npx wrangler deploy`
here, then `npx wrangler secret put` for each secret above.

## Daemon side

Turn on the experimental `mobile-companion` flag and name the provider in the daemon's `orrery.config.yaml`:

```yaml
experimental:
  mobile-companion: true
mobile:
  push:
    provider: relay
    url: https://<the Worker's address>
    credentialFile: /etc/orrery/push-relay.token   # a file path, never the token
```

Keep the file outside the workspace. A relative path is resolved from the config file's directory.
The credential file must hold the relay token and nothing else. The provider is built when
`orrery serve` starts; restart it after a change. `docs/daemon-security.md` ("Attention alerts")
has the rest, including `provider: apns` for a host that holds its own key.

## Check before relying on it

FCM sends, the Firebase project and the service account are not exercised by the tests, which use
synthetic data only; confirm the first live Android send the same way (`acceptedBy: fcm`).

APNs speaks HTTP/2 only. Confirm on the first live send (`devices.list` shows `lastAcceptedAt`)
that the Worker's outbound `fetch` reaches APNs; if it does not, use `provider: apns` on a host
until it does.
