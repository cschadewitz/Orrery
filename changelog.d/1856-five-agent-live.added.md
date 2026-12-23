- **testing:** peer collaboration was run once with five agents on a real model (#1856). They asked,
  answered and reported to each other, an operator's steer reached a running turn, and one message
  held back during a daemon restart was delivered once afterwards. The second daemon ran on the same
  machine, over loopback SSH. Crashes at every step, quotas under load and two separate machines were
  not tested with a real model.
