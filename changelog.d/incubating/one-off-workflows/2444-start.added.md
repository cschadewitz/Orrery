- **core, engine, daemon:** An approved one-off workflow can be recorded and started without registering
  it (#2444, incubating flag `one-off-workflows`). The start checks the graph, its inputs and every
  published workflow it reaches again, runs with the approver's authority, and makes at most one run for
  an approved action, also when the daemon stops halfway. Nothing else can start the recorded graph, and
  no list shows it. Nothing calls it yet: the coordinator's tools follow in #2445.
