- **app:** saved HTTPS connections in the connection dialog (#1646), with the experimental
  `tailnet-hosts` flag: a name and a daemon's `https://` URL, such as a Linux host's tailnet
  ingress, and the credential issued for this computer, imported from a file and kept in the
  system keychain. The credential is only ever sent to that exact URL, and changing the URL
  forgets it.
