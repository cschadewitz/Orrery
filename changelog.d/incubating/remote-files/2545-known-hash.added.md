- **daemon, protocol:** `files.stat` takes `knownHash` (#2545, protocol 2.199, incubating flag
  `remote-files`) and answers `unchanged` instead of describing a file the caller has already. On the
  daemon's own host and over an SSH host's helper that takes no copy of the file; over plain SFTP it
  does. `hello` lists the parameter in `fileFields`. A file that is asked about while it is being
  copied is copied once more for everyone who asked, not once for each, and of a file that is
  rewritten again and again the daemon keeps the last versions and not all of them.
