- **protocol:** 2.160 adds the `container` kind of `hello.deployment`: `{ kind: "container",
  image, digest? }`, sent to a caller holding `config.read` and withheld from a client older than
  2.160, whose `hello` would otherwise fail to parse (#1866). Main jumps from 2.135 by assignment;
  2.136-2.139 stay with the hooks block.
- **docker:** the server image sets `ORRERY_DEPLOYMENT_KIND=container` and `compose.yaml` passes
  `ORRERY_DEPLOYMENT_IMAGE: ${ORRERY_IMAGE}`, so `orrery serve` reports the image the operator
  pinned, with its digest when pinned by digest. Off behind the `docker-images` flag (#1866).
- **app:** the connection dialog shows a containerized server's image and short digest, says
  "This server runs in Docker. Update it by pulling a newer image and recreating the container.",
  and offers no SSH update (#1866).
