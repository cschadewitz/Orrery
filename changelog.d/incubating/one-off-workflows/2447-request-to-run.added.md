- **cli, daemon:** A test takes a plain request through `orrery serve` to a finished one-off run after one
  approval, on a real Claude Code with a scripted model, and checks that nothing was saved (#2447,
  incubating flag `one-off-workflows`). The prompt-injection suite now covers one-off workflows, and the
  docs state their limits. The same case can run by hand with a real model.
