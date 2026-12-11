- **app:** Saved HTTPS connections are offered with the `docker-images` flag as well as
  `tailnet-hosts` (#1863). With `docker-images`, and never with `tailnet-hosts` alone, Add a
  machine has a Running in Docker choice: the steps to front the container with a TLS sidecar
  and issue a credential with `docker exec`, and the HTTPS connection form. It never sets a
  container up over SSH. Off behind the `docker-images` flag.
