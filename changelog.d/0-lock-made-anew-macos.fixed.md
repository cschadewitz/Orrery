- **store:** On a Mac, an operation could fail with `EACCES: permission denied, open '….lock/owner.….json'` when
  several wanted the same lock at once. It waits for its turn now, like any other.
