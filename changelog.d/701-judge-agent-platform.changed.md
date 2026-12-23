- **app, daemon:** The plain-language rule judge's setup checklist says when the daemon's machine cannot run the
  agent you chose as the judge: Claude through the Agent SDK needs Linux or macOS, and Codex needs Linux x64 (#701).
- **protocol:** 2.170 adds the optional `platformUnsupported` to `judge.status`'s `state: "agent"` (#701).
