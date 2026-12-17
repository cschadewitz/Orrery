- **engine:** The feedback git publisher (#453): pushes a candidate commit to a pull request's
  branch through the effect outbox, with an exact expected-head lease and only as a
  fast-forward, never forced. The token reaches git only in that child process's environment;
  git runs with no system or global config, credential helper, hooks or prompts, in a scratch
  repository of its own. An unacknowledged push is settled by reading the remote ref by object
  identity. The destination is re-read from the current binding before the remote is contacted
  and again right before each push, with the publisher lease: a changed repository, binding
  revision or ref sends nothing, and an open effect is then read but not retried. Nothing calls
  it yet.
