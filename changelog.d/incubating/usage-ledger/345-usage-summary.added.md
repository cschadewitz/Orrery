- **cli:** `orrery usage [--from t] [--to t] [--by agent|model|project|account|workflow|step]`: the
  tokens and cost of the agent turns in a window, from the usage ledger. Costs charged and costs
  estimated are apart, and turns whose figures are not known are counted, never taken as zero (#345).
- **daemon:** the daemon records each run in the usage ledger as it ends, and `usage.summary`
  (protocol 2.186) records what is missing before it answers. It also says, for each agent, which of
  tokens, cost, balance, plan allowance and reset time Orrery can learn on its route (#345).
