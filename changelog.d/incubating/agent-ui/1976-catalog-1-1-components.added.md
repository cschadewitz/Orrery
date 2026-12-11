- **app:** With the `agent-ui` flag on, the Views surface draws the three component kinds of
  view spec 1.1 (#1976). A `timeline` is one bar per bucket the daemon counted, a segment per
  status, with the bucket under the pointer or the arrow keys printed in full and every
  bucket available as a table. A `workflow-graph` and a `dependency-graph` are the workflow
  viewer's and the Plan graph's drawings, read-only, in a window that pans and zooms: one tab
  stop with the canvases' own keys, the selected node printed under it, every node available
  as a table, and a dependency node opening its work item. A view draws at most four graphs
  and a timeline at most thirty buckets. Every block that draws rows now draws no more of them
  than its spec asked the daemon for (the binding's limit, or the source's default), whatever
  the daemon answered, and says so when rows were left out: a view cannot draw past the row
  budget it was saved under.
