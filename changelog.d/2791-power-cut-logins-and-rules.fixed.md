- **daemon:** A power cut no longer undoes a login that was just revoked, or a permission rule that was just saved. Before,
  the old file could come back if the power went within seconds. A daemon could also find its `auth/credentials.json`
  empty and never start again. Should that file be damaged, the message now names it and says what to do.
