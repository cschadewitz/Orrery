- **protocol:** `orrery remote push-repo`, `orrery remote agent` and the app's watch-only connections
  refuse a server whose SSH host key was never saved. They used to accept and save the key it
  presented. Run `orrery remote add` for the server first (#2549).
