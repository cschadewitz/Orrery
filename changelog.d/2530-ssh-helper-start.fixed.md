- **agents:** an agent's file request on an SSH host no longer waits forever when that host's
  `python3` cannot bind files, or when what Orrery starts there does not answer as its helper. The
  first now goes over SFTP, and the second fails with an error (#2530).
