# Daemon dashboard approve-in-app sign-in v1: shared fixtures

The fixtures for approve-in-app sign-in (#2018, protocol 2.99, tracking #2002): the owner's
`dashboard.signin.pending`, `dashboard.signin.approve` and `dashboard.signin.deny`, and the
browser's `POST /dashboard/api/signin` (`start`) and `POST /dashboard/api/signin/wait` (`wait`),
and the `dashboard.signin.changed` notification (`changed`, protocol 2.106).
The contract in code is [`src/dashboard-signin.ts`](../../src/dashboard-signin.ts);
`test/dashboard-signin.test.ts` decodes every case.

All values are invented. No answer was captured from a daemon, an account or a machine.
`192.0.2.0/24` is a documentation range, and no token here was ever issued.

[cases.json](cases.json) holds, per answer, the values a consumer reads (`"decode": "accept"`)
and the ones it must refuse (`"refuse"`), each with what it shows. The refusals that matter
most: no answer carries a token or a pre-session cookie, `waiting` says nothing but when the
request ends, and an approval issues only a read-only preset.
