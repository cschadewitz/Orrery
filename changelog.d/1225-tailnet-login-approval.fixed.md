- **daemon:** a step sent to a machine whose tailnet policy asks for login approval (Tailscale SSH
  check mode, the default for your own devices) fails at once and says so, with what to do. It used
  to wait 30 seconds and then say only that the SSH connection did not finish opening in time
  (#1225, experimental `tailnet-hosts`).
