- **app, cli, protocol:** The approval card of a one-off workflow (#2445, incubating flag
  `one-off-workflows`), in the app and in `orrery coordinator chat`. It shows the whole graph, every
  prompt and input, and apart from them what Orrery checked: each agent, its host and shell rules, who
  answers each gate, what published workflows may do, and the turn limit. `readOneOffCard` is the one
  reading both draw. A graph it cannot show whole cannot be approved. The chat takes `/approve <id>`,
  `/deny <id> [note]` and `/check <id>`. A decision whose answer is lost is reported as unknown, for
  every coordinator action, never as "not decided".
