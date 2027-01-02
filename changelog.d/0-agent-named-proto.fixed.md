- **config:** no agent can be called `__proto__`. Rules saved for an agent of that name were lost without a word, a deny
  among them. The config and the saved rules are now refused with the reason, as long as they hold that name: give the
  agent another id, and move its rules in `orrery.permissions.json` to it.
