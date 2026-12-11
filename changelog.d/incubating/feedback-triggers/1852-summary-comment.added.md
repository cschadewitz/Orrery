- **integrations, engine:** The feedback summary comment (#1852): a GitHub write client that can
  only create a pull request comment, and a comment publisher that posts one summary per batch
  through the effect outbox, only to the intent's own pull request and only while the current
  binding still authorizes it. The comment mentions the reviewers, says what was pushed, and
  lists what was not addressed. It carries a hidden tag, an HMAC under the daemon's key over the
  effect, the repository and pull request, and the exact text. A lost response is settled only by
  a comment from the publisher's own account with the exact stored body; a comment not found
  leaves the effect uncertain and is never posted again automatically. Nothing calls it yet.
