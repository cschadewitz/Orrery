- **cli:** `orrery triggers enroll github <owner>/<repo>`, `list`, `disable`, `enable` and
  `unenroll` (#449), behind the `feedback-triggers` flag: one binding per repository per
  workspace, kept owner-only in `auth/feedback-bindings.json` beside the config and changed only
  by compare-and-swap on its revision. Enrollment resolves the repository, reviewers, opt-out
  label and the token's own account to numeric ids once, refuses a name the provider answers for
  under another spelling, and leaves the binding `enrolling` until its baseline is taken. This
  build cannot reach GitHub yet, so `enroll` refuses until the read client lands.
