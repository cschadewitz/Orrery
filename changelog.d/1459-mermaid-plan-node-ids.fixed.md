- **core:** The plan graph's Mermaid export gives every plan item, decision and external
  dependency its own node id. Two ids that differ only in punctuation, such as `wi_a-b` and
  `wi_a.b`, no longer merge into one node, and an id Mermaid reads as syntax gets a stand-in.
