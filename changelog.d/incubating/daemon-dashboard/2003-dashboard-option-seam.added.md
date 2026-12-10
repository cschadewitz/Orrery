- **daemon, core:** The daemon dashboard has a decision record (ADR 0015), an incubating flag,
  `daemon-dashboard`, and the option `startDaemon` takes for it (#2003): where the page's static
  files come from (an `AssetSource`), which listeners carry its routes, and its session limits.
  No route exists yet, so `/dashboard/` still answers the daemon's ordinary 404. Nothing is
  mounted unless the flag is on, the option is given and it lists a listener: none is a default,
  and listing the main listener refuses the start unless it is bound to loopback with no reverse
  proxy. A dashboard path is looked up only behind its listener's transport gate.
