- **remote hosts:** setting up a Linux machine you reach through Tailscale SSH works. Setup and
  updates found no systemd user manager there, and copying the signed bundle from your computer
  failed, because of how Tailscale SSH starts a session (#1225, experimental `tailnet-hosts`).
- **remote hosts:** using a pushed repository and copying workflows to a Linux server, from the
  command line or the app, no longer stops at "A remote command word has unsupported characters"
  (#1235).
