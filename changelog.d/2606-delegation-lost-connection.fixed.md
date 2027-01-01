- **daemon:** work delegated to another daemon now survives a lost connection properly. An answer
  given to a remote gate while the connection is down is sent when it returns, a remote run whose
  parent run ended meanwhile is stopped once the remote can be reached again, and work left by an
  ended run no longer blocks enrolling that remote again.
