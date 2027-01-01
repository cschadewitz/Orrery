- **daemon:** enrolling a server for the dashboard again sends the saved credential over the same
  connection on which the server proved itself, so nothing that takes its port in between gets it.
- **daemon:** an enrollment that is cut off or fails no longer leaves a copy of a credential behind:
  a failed write removes it, and the next enrollment of that server clears what a crash left.
- **daemon:** the lock that keeps enrollments of one server apart is put in place whole, with its
  owner's name, where the file system has hard links. A lock that can't be read, or can't be proven
  left by a crash, counts as in use, and the message names the file to remove.
- **daemon:** when a remote server's shell start-up files print text, or the answer that issued a
  credential is lost, Orrery looks for that credential in the server's own list and revokes it. If
  that can't be confirmed, it says so: an enrollment keeps it listed and tries again, and setting up
  a server says when its short-lived credential expires.
