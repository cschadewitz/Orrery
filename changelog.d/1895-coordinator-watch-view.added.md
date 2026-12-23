- **app, daemon:** Watches and notifications on the coordinator thread view (#1895, protocol 2.91,
  experimental flag `coordinator`). A thread read now carries the thread's watches, each by its run
  and what it waits for, with where it stands (armed, fired, withheld, expired, cancelled or ended),
  when, and what came of its latest fires, and the notifications the coordinator sent with
  `notify_user`. The panel lists the watches under the thread's header and shows each notification
  in the conversation, the agent's words drawn as plain text. A person may cancel an armed watch
  from the panel (`coordinator.watches.cancel`, absent on `--read-only`); the row asks first, and
  the coordinator has no tool that does this. A new notification is a card in Attention until it is
  dismissed or its thread is opened, and tells a window in the background once, in the app's own
  words. What was seen is remembered per daemon.
