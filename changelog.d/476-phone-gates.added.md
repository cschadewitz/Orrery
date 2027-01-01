- **workflows, daemon, app, ios:** Phone gates (#476, protocol 2.172). A `gate` marked
  `phone: continue-or-stop` can be answered from a paired phone. Loading the workflow checks its
  graph: exactly two options, one whose edge goes past the gate (Continue) and one whose edge goes
  to an `end` with outcome `cancelled` or `failure` (Stop the run), each picked by
  `when: "choice == '<id>'"` or the one default edge. A marked gate that does not prove both is
  refused with the reason. The phone shows only Orrery's words, "Let <workflow> continue past
  <step>?" with Continue and Stop the run, confirmed with Face ID or the passcode; the question,
  the labels and every prompt stay on the desktop. The answer is recorded as a desktop answer is,
  and the run takes the edge when it is resumed on the desktop. The daemon checks the marker again
  on the definition the run pinned at every preparation and submission, so a gate that changed is
  refused. Read-only, keyless and out-of-scope phones are never offered one, every unmarked gate
  stays on the desktop, and an answer an earlier phone build recorded stays read-only. The desktop
  marks such a gate "Can be answered from your phone". Off behind the `mobile-companion` flag.
