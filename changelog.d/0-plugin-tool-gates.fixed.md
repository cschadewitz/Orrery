- **hooks:** a plugin that registers a gate on tool calls (`tool.pre`, `permission.request`) is refused with a clear
  message, and the daemon does not start with it (experimental `hooks`). Such a gate was accepted and never asked, so
  what it was to stop went ahead. Take it out of the plugin and configure a hook there instead.
- **hooks:** a plugin's gate on memory notes (`memory.admitting`) is asked before a note becomes active, as documented. It
  was accepted and never asked.
