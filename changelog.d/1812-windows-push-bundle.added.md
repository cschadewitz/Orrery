- **remote:** `orrery remote add --push-bundle` and the app's **Copy the signed bundle from this
  computer** now work for a Windows server too, so a Windows machine with no internet access can be
  set up. Your computer fetches the signed Windows server bundle, the pinned cosign and Sigstore's
  trusted root and copies them over the pinned SSH connection; the machine checks the signature
  itself, with the same pins as before. In the app this is the default for a machine on your
  tailnet, as it is for Linux. Behind the experimental `tailnet-hosts` setting (#1812).
