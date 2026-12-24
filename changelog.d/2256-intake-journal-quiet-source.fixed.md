- **store:** Feedback triggers: a scan that finds the same open pull requests at the same heads no longer writes a checkpoint.
  A quiet repository, polled every minute, used to add about 600 KB a day with one open pull request, and would have reached
  the journal's 16 MiB bound, where intake stops, in about a month.
