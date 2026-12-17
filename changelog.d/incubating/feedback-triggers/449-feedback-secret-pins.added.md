- **daemon:** Feedback-trigger tokens (#449): a pinned secret may name its `purpose`
  (`feedback-source` or `feedback-publisher`; absent stays `review-judge`). Such a token is read
  only for a principal whose current credential has a matching `feedbackSecrets` entry (secret,
  host binding, purpose, destination and source; no wildcard), checked before the read and again
  at the hand-off on one copy of the request, and audited by ids. The pinned destination is a
canonical endpoint URL, enforced per request by the GitHub transport through
`feedbackSecretToken`, paging links and redirects included. A judge refuses it, `auth issue --secret` refuses to grant
  it, and no source may be pinned for two purposes. Nothing reads one yet; reads are refused while
  the `feedback-triggers` flag is off.
