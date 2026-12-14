- **deploy:** Releases from the 0.10 line can have a signed multi-architecture image of the
  headless server, `ghcr.io/cschadewitz/orrery-server` (`linux/amd64` and `linux/arm64`). It is
  built from the release's own signed bundles, signed keylessly by Release (server image), and
  carries SLSA provenance and SPDX SBOM attestations. A release candidate is tagged `X.Y.Z-rc.N`
  and a final `X.Y.Z`; the release workflow never moves either tag, but the registry does not
  lock them, so pin and verify the digest the release records. Verify an image with
  `cosign verify` and `gh attestation verify` as docs/RELEASING.md shows. The image is optional on a release while
  it incubates (#1865).
