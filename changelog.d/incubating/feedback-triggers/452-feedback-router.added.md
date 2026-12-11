- **engine:** A feedback router (#452): a pure function with a rule version that decides, from
  provider ids alone, whether a pull request review is accepted, suppressed or dropped, with a
  stable reason code. It never reads feedback text. An account that is not enrolled is only
  counted, never kept, and an inline comment is judged by the state of the review it names,
  checked by id. Nothing calls it yet; it is off behind the `feedback-triggers` flag.
