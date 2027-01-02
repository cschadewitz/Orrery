- **store:** A list of runs, one run and a run's events no longer look through every private record in the store for each
  run they read, so they stay fast with thousands of finished runs. With 1,000, the first list takes about two seconds
  where it took about half a minute. Each step of a run looks through them fewer times too (#408).
