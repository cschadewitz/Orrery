- **app/cli:** With the experimental `feedback-triggers` flag on, a push or comment whose outcome Orrery cannot confirm no
  longer blocks its pull request for good. **Stop trying**, in **Runs → Triggers**, checks GitHub once more, then records it
  as not confirmed and never sends it again, so the pull request can take new feedback.
