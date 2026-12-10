- **integrations, engine:** The feedback summary comment (#1852): a GitHub write client that can
  only create a pull request comment, and a comment publisher that posts one summary per batch
  through the effect outbox. The comment mentions the reviewers, says what was pushed, and lists
  what was not addressed. It carries a hidden tag, an HMAC under the daemon's key over the effect
  and the exact text, so a lost response is settled by finding the tag rather than by posting
  again. Nothing calls it yet.
