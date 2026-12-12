- **deploy:** Releases from the 0.10 line can carry a signed headless server bundle for Linux
  arm64 hosts, `orrery-server-X.Y.Z-linux-arm64.tar.xz`, built natively on an arm64 runner and
  signed by the same workflow identity as the linux-x64 bundle; it is optional while it
  incubates. `orrery-release.py stage --bundle` and `fetch-bundle` pick the bundle for the
  machine they run on, and `fetch-bundle --platform` names one. `auto-update` on an arm64 host
  now says that the update feed offers linux-x64 bundles only before it downloads anything
  (#1858).
