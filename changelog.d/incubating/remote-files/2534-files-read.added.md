- **daemon, protocol:** Read any artifact of a run as bytes (#2534, protocol 2.193, incubating flag
  `remote-files`): `files.stat` says what a file is and the hash of the version it is sent as, and
  `files.read` answers one piece of up to 1 MiB of exactly that version. Every piece is authorized on
  its own. Text arrives with the run's protected values redacted; a file that is not text and contains
  one is not sent. Until now a picture, a PDF or a recording in the store could not reach any client.
