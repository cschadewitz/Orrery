- **coordinator:** News from a watch is kept until a turn can tell it (#2676). It was lost when the
  coordinator was answering in another thread as a watched run finished, and when its agent failed or
  the daemon stopped during the turn that told it.
