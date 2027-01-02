- **daemon, protocol:** a paired phone can see the pictures and files of a run (#2548, protocol
  2.198, incubating flags `mobile-companion` and `remote-files`). `mobile.run` and
  `mobile.attention` list a run's files by name, type and size, and a decision or permission ask
  lists the ones it is about. `mobile.fileStat` and `mobile.filePiece` serve them in pieces of at
  most 256 KiB, asking the device's rights and the run's visibility each time. Only a device
  allowed artifact contents gets bytes; every other one gets names. Files in the workspace folder
  are never served to a phone.
- **ios:** the iPhone shows a run's pictures, recordings and PDFs from run detail and from an
  approval (#2548). A file is shown only once its SHA-256 matches, goes on where it stopped, and
  waits for a tap that says its size when more than 5 MiB would come over mobile data or in Low
  Data Mode. Fetched files are protected while the phone is locked, kept out of backups, limited to
  200 MiB and removed with the pairing.
