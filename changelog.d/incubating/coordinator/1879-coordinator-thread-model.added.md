- **core:** Coordinator threads have a model: one journal per thread of what the person and the
  coordinator agent said, its turns (started, finished, interrupted), the tool calls it made and
  what they returned (as digests and the ids they named, never bodies), and reserved records for
  the actions a person will approve. A reducer folds a journal into the thread and refuses any
  event that does not follow from the ones before it. Nothing uses it yet; it is off behind the
  `coordinator` flag.
