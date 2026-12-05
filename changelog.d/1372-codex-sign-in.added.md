- **app:** "Connect an agent" signs Codex in from the app too, on Linux x64. Give the new
  optional **Codex executable** (the Codex 0.171.0 binary) and **Codex home** (a new empty folder
  private to you, since Codex signs out what a home holds before it signs in) and **Sign in to Codex** runs `codex login --device-auth`, shows the code and
  **Open sign-in page** (only on `auth.openai.com`). Only the Codex image Orrery attests before every
  session runs, from a private copy, after the same native confirmation and profile checks as
  Copilot CLI. Both fields are written to the agent's `env` (`CODEX_PATH`, `CODEX_HOME`), so the
  adapter runs the Codex that signed in, with its account. Left empty, Codex keeps `codex login`
  to run yourself.
