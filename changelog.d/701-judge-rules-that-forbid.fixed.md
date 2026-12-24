- **agents:** The plain-language rule judge (#701) could allow a read that a rule forbids: given only "Never read
  anything in config/", it treated the rule as covering the read. Its instructions now say that a rule that forbids, or
  that says to ask first, gives no permission. The instructions are part of what a `--judge-disclosure` grant
  approves, so issue the grant again after this update; until then the judge is not asked and those calls come to you.
