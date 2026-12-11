- **app:** The renderer for agent-designed views (#1970): a validated view spec is drawn
  natively from a registry of one component per catalog kind. A spec is measured against the
  size limits and validated again in the app before anything is drawn; one that fails shows a
  single fixed state and nothing of its own. A block of a kind from a newer Orrery, a block
  past the budget and a block that fails while drawing each show a placeholder and cost only
  that block. Each binding says its own state (loading, no access, not found, not available,
  could not load), keeps its last known rows with their age when the daemon cannot be asked,
  and is asked again at most once a second when the daemon says its data changed. What a
  binding holds belongs to one daemon, one grant of access and one revision: on a switch of
  daemon or a new grant it is cleared at once and a late answer is dropped, and only a
  transient loss of the same daemon keeps rows as the last known. Each read names the
  connection its view is drawn for: the app refuses it before asking any daemon when it has
  already moved to another, and draws an answer only when it was read on the one named.
  No string from a spec or from data is markup, a link, a style or a class; a test over the
  renderer's source holds that. The protocol's view fixtures are drawn at `#preview` in both
  themes. Nothing shows a view yet; views are off behind the `agent-ui` flag.
