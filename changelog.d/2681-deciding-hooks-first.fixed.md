- **hooks:** Slow hooks that only observe no longer hold up hooks that decide. A quarter of
  `hooks.limits.maxConcurrent` is kept for the ones at a gate, and they go first when processes are short (#2681).
