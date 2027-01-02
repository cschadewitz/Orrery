- **engine:** Cancelling a run also ends a child run that is just starting. Such a child could run on to
  its end, and the refusal showed up only as an unhandled `RUN_LEASED` error.
