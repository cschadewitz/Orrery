- **agents:** When a Claude session on an SSH host closes normally, programs Claude left in the background
  there, such as a dev server, now keep running, as they already do on your own machine. A failed or stuck
  session and a lost connection still end everything (#1952).
