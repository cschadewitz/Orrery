- **app:** Open a file of a run from where it is named (#2541). A path in an agent's output, a tool
  call, a coordinator's answer or a peer message is a link that shows the file in the docked panel, at
  its line, and closing it gives focus back. Only a path in the run's workspace that is written as one is
  a link; nothing is asked of the daemon until you point at it or open it. Pictures a tool returned are
  shown small under its output, and an approval shows them over its options. A row's menu has **Copy
  path** and **Copy link**; an `orrery://file/…` link opens the app on the file and carries no address or
  credential. The command palette lists the last 20 files opened in the window. A daemon without the
  `files.*` methods, or a credential without `files.read`, leaves workspace paths as text. Off behind
  the `remote-files` flag.
