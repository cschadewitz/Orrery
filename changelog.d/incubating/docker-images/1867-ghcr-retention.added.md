- **deploy:** Old images of the server image package are reported weekly for cleanup, and
  deleted when a maintainer dispatches the cleanup with `delete`; a scheduled run never
  deletes. Untagged images from interrupted or repeated release runs go after 14 days. A release candidate's image goes
  30 days after its final is published, except each line's last candidate. Finals, the
  `latest`, `X.Y` and `preview` targets, and every recorded image are always kept, together
  with their signatures and attestations (#1867).
