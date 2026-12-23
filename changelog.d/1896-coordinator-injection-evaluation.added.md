- **daemon, testing:** Prompt-injection fixtures and evaluation for the coordinator (#1896,
  experimental flag `coordinator`). Injected tool calls are placed in run logs, artifacts, permission
  asks, workflow files, memory notes, peer messages, linked daemons' answers and the app relay. A
  scripted stand-in model obeys every one of them. Through the real daemon and gateway, each change
  becomes a card for the person or is refused, and nothing runs without a decision. A turn started
  by a watch proposes nothing. A real-model pass is opt-in and never runs in CI
  (`ORRERY_COORDINATOR_INJECTION_LIVE=1`). The result is in `docs/coordinator-injection.md`. The
  coordinator's draft edit and review tools now say that draft text is untrusted data.
