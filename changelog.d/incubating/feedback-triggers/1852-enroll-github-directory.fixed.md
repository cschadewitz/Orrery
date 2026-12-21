- **cli, daemon, integrations:** Feedback triggers: `orrery triggers enroll github` now reaches GitHub (#1852).
  Before this change, every build refused enrollment with "this build does not have yet", because the CLI's provider lookup was never wired to the GitHub read client.
  Enrollment now:
  - resolves the repository, the reviewers, the source token's account and an opt-out label on `https://api.github.com`, using `GET` requests only;
  - reads the binding's `feedback-source` token from the enrolling process's own environment, under the catalog's pin checks (`feedbackEnrollmentToken`);
  - checks those pins on every request.
  Run it with the source secret's variable set. Incubating, not a certified guard.
