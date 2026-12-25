- **engine:** a `parallel` step, loop or subworkflow no longer waits for ever when one child's gate is
  answered while another child still works (#2599). It goes on when its last child ends.
