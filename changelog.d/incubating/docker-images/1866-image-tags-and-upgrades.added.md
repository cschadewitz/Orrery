- **deploy:** The server image (`ghcr.io/cschadewitz/orrery-server`) has floating tags that
  follow the server update rings. `latest` and `X.Y` move when the `stable` ring reaches
  everyone, `preview` when the `preview` ring does, and none ever moves back. The labels
  `io.github.cschadewitz.orrery.protocol` and `io.github.cschadewitz.orrery.store-epoch` show
  what an image speaks and stores before it is pulled. Update with
  `docker compose pull && docker compose up -d`. A store from the previous format is carried
  forward once on start, after a backup in `format-backups/`, unless
  `ORRERY_DOCKER_CARRY_FORWARD=0`. An older image refuses a converted store and prints the
  commands to restore the backup (#1866).
