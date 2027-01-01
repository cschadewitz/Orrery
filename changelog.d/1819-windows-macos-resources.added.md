- **daemon:** Machines now shows CPU and memory for a daemon on Windows or macOS, the desktop app's own
  included (#1819). Swap or pagefile is still unknown there. On macOS, a daemon run on a Node 24 with
  libuv older than 1.52 reports memory as unknown; the desktop app is not affected.
