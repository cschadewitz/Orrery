- **app:** Settings › Dashboard (#2018), behind the `daemon-dashboard` flag and shown only by a
  daemon that lists `dashboard.status`: whether the dashboard is served and on which listeners,
  the browsers waiting for approve-in-app sign-in with code, listener, client address and end,
  with **Approve** (dashboard or viewer access, 1, 7 or 30 days) and **Deny**, and the open browser
  sessions with **Sign out**. It refreshes on `dashboard.signin.changed` and never polls; a refusal,
  such as a credential without `permissions.grant`, is said in words and announced.
  Every read and act names the daemon and grant its row was drawn for, and the app refuses it,
  sending nothing, if focus moved to another daemon or the grant changed since.
