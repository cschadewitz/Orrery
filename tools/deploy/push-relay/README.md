# Push relay Worker

A Cloudflare Worker that sends the mobile companion's attention alerts to APNs (#475). It holds
the APNs auth key, so a daemon does not need one: a daemon holds only a relay credential.

It accepts one request, `POST /v1/push` with `Authorization: Bearer <relay token>`:

```json
{ "token": "<device token>", "environment": "production", "template": "attention-waiting",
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

Answers: 200 accepted by APNs (not delivered), 410 the device token is dead, 413 the body is too
large, 429 rate limited, 502 any other APNs answer, 503 the relay is not set up, 401 an unknown
daemon.

`worker.js` is the Worker; `tools/test/push-relay.test.js` holds it in Node against a fake APNs.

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

To run your own relay, copy `wrangler.toml.example` to `wrangler.toml`, run `npx wrangler deploy`
here, then `npx wrangler secret put` for each secret above.

## Daemon side

With the `mobile-companion` flag on, in the daemon's `orrery.config.yaml`:

```yaml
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

APNs speaks HTTP/2 only. Confirm on the first live send (`devices.list` shows `lastAcceptedAt`)
that the Worker's outbound `fetch` reaches APNs; if it does not, use `provider: apns` on a host
until it does.
