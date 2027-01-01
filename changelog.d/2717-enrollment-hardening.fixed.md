- **daemon:** enrolling a server for the dashboard again sends the saved credential over the same
  connection on which the server proved itself, so nothing that takes its port in between gets it.
- **daemon:** an enrollment that is cut off or fails no longer leaves a copy of a credential behind:
  a failed write removes it, and the next enrollment of that server clears what a crash left.
- **daemon:** a server can be enrolled again after a crash during its enrollment, also when the
  restarted daemon has the same process id, as in a container, or the lock file was left empty.
- **daemon:** enrolling a remote server whose shell start-up files print text no longer leaves the
  credential it issued valid there. The same holds for the short-lived one that sets up a server.
