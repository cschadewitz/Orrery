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

## One-time setup (owner)

1. **Apple.** In the Apple developer account (the team in `docs/RELEASING.md`):
   - note the **team id** (ten characters);
   - create an **APNs auth key** (Keys, Apple Push Notifications service), limited to the app
     `com.schadewitz.orrery.companion`, and download its `.p8` once; note its **key id**.
   The topic is the bundle id, `com.schadewitz.orrery.companion` (`APNS_TOPIC` in
   `wrangler.toml.example`).
2. **Cloudflare.** An API token that may edit Workers on the account that hosts the update feed,
   and that account's id.
3. **A relay token per daemon.** Make one with `node -e "console.log(require('crypto').randomBytes(32).toString('base64url'))"`.
   Put it in a file on the daemon's host, readable only by the daemon's user. The Worker keeps
   only its SHA-256: `printf %s "$TOKEN" | sha256sum`. Revoke a daemon by removing its entry.
4. **GitHub.** In the repository's `push-relay` environment (deployments from `main` only), set
   these secrets:

   | Secret | Value | Becomes the Worker secret |
   | --- | --- | --- |
   | `CLOUDFLARE_API_TOKEN` | the Cloudflare API token | |
   | `CLOUDFLARE_ACCOUNT_ID` | the Cloudflare account id | |
   | `APNS_KEY_ID` | the key id | `APNS_KEY_ID` |
   | `APNS_TEAM_ID` | the team id | `APNS_TEAM_ID` |
   | `APNS_KEY_P8` | the whole `.p8` file, PEM | `APNS_KEY_P8` |
   | `PUSH_RELAY_TOKENS` | `{"<sha256>": {"name": "home-server"}}` | `RELAY_TOKENS` |

   Optionally set the variable `PUSH_RELAY_ROUTE` to a custom domain on that account. Without
   it the Worker is served on its `workers.dev` address.
5. **Enable the deploy.** Set the repository variable `PUSH_RELAY_DEPLOY_ENABLED` to `true`
   (Settings, Secrets and variables, Actions, Variables). This one-time owner action is the
   maintainer gate for the first deployment: until it is set, **Push relay (deploy)**
   (`.github/workflows/push-relay-deploy.yml`) skips every run with a notice, and no job enters
   the `push-relay` environment or sees its secrets. There is no per-run approval after that.
   Set it back to anything else, or delete it, to stop deploying.
6. Run **Push relay (deploy)** from `main`. It skips, with a notice, until every secret is set.
   It also runs when this directory changes on `main`.

To deploy by hand instead: copy `wrangler.toml.example` to `wrangler.toml`, run
`npx wrangler deploy` here, then `npx wrangler secret put` for `APNS_KEY_ID`, `APNS_TEAM_ID`,
`APNS_KEY_P8` and `RELAY_TOKENS`.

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
