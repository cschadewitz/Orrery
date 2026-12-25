- **engine:** a binary deliverable (a picture, a PDF, a recording, an archive) is stored byte for byte, from
  this machine and from SSH hosts with and without SFTP. It used to be read as text, which damaged it. Its type
  is the deliverable's `mediaType`, or with none its file extension. It may be at most 256 MiB, and one that
  holds a secret value the run was given is refused, as it cannot be redacted. A `validate` rule about text on
  one is now a problem that says so, and a prompt that takes one as input gets its name, type, size and path.
