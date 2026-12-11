# Daemon dashboard owner methods v1: shared fixtures

The fixtures for the owner's dashboard methods (#2017, protocol 2.155, tracking #2002):
`dashboard.status`, `dashboard.sessions.list` and `dashboard.sessions.revoke`. The contract in
code is [`src/dashboard-sessions.ts`](../../src/dashboard-sessions.ts); `test/dashboard-sessions.test.ts`
decodes every case. They answer no packet, so they are not in [`dashboard-v1`](../dashboard-v1).

All values are invented. No answer was captured from a daemon, an account or a machine.
`example.invalid` is an inert reserved name and `192.0.2.0/24` a documentation range.

[cases.json](cases.json) holds, per method (`status`, `list`, `revoke`), the answers a consumer
reads (`"decode": "accept"`) and the ones it must refuse (`"refuse"`), each with what it shows.
The refusals that matter most: a session row never carries a cookie, a token or a hash of
either, and its id is `ds_` and 16 characters, never a cookie value.
