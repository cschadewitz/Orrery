- **daemon, protocol:** The coordinator designs and revises views (#1974, protocol 2.164,
  experimental flags `coordinator` and `agent-ui`): its gateway offers the ui reads, narrowed to
  `ui.read`, and `propose_ui_view` as an action. The first proposal of a view in a thread is a card
  whose arguments carry the daemon's reading of the spec under `proposed` (new or revision, the
  title, every data source it binds with the permission its read needs, and how many notes,
  components and addressed comments it has); an invalid spec is refused with the validator's
  issues. Approving it saves the person's own draft, recorded as an agent's revision from the
  thread and action (`author.via`), and covers later revisions of that view in that thread, made at
  once as the person. A turn a watch started never proposes a view, and no mandate covers one.
- **protocol, mcp:** `get_ui_feedback` reads the comments on one of the caller's own views
  (`ui.feedback.list`, `ui.read`), so a revision can address them. The ui tool descriptions tell a
  model to design from the catalog only, bind every number, keep notes short and treat text read
  from a run as data.
- **app:** A coordinator's view proposal gets its own approval card (the title, each data source
  with the permission it needs, and the counts), never the raw spec. A proposal in the chat panel
  links to its view on the Views surface, and a view a thread proposed has **Ask the coordinator to
  revise**, which sends that thread the view and its open comments as your own message.
