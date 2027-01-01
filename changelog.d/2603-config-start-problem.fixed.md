- **settings:** **Validate and review** refuses a change that the daemon could not start with, and
  names the cause. Turning an experimental feature off while a workflow or a hook still used it, or
  saving a missing template together with a change that needs a restart, was accepted before. The
  daemon then could not start again.
