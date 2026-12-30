- **daemon:** `config.set` refuses a patch path that names an object's prototype, such as
  `__proto__`. Following one changed every object in the daemon until it restarted, and could show it
  permission rules that are in neither document. The pins in a workflow draft had the same flaw.
- **daemon:** `config.set` refuses a list index past the next free one. A very large index could use
  up the daemon's memory.
