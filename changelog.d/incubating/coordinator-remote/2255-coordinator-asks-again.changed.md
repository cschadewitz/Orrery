- **daemon, app:** When a linked daemon restarts, or comes to serve another store, a thread that had
  approved it now asks you again in the same thread, on a card that says so and names both stores,
  and then reads it (#2255). Before, that thread was refused for good and only a new thread could ask.
  Nothing is asked of the daemon on the old approval, and a turn a watch started is still refused.
