- **cli, engine:** Feedback triggers' publish token handed to git (#1852): under `orrery serve`, a
  candidate that passes every publisher gate on input-bound verify evidence is now pushed to its
  pull request's branch on `github.com` over HTTPS, with the binding's pinned
  `feedback-publisher` secret. The token is read for the binding's trigger principal through its
  token grant, only right before the push (a held push opens no secret), only for exactly the
  remote `https://api.github.com` serves for the binding's repository, and reaches only that git
  process, on a pipe read by a one-shot credential helper: never on argv, in a URL, in git config
  on disk or in the environment. Missing, refused or unreadable, the push is held
  (`publisher-secret-unavailable`) as before. So with the flag on, sealed verify set and a
  repository enrolled, `serve` will push to that repository's pull request branches. Incubating,
  not a certified guard; it has had no live run yet.
