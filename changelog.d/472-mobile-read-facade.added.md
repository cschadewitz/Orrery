- **daemon:** A paired phone can read the daemon (#472, protocol 2.121): `mobile.session`,
  `mobile.runs`, `mobile.run`, `mobile.attention` and `mobile.artifact` answer the mobile read
  contract to a device credential holding `mobile.read`, within that device's scope. Replies hold
  ids, statuses and times, and text only for plain text and Markdown artifacts; prompts,
  variables, agent output, paths, host names and error text are never sent. Off behind the
  `mobile-companion` flag.
