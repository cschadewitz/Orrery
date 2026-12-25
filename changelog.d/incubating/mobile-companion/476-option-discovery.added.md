- **daemon:** `mobile.commandPrepare` discovers an answer's options (#476, protocol 2.172). An
  `answer` with no `optionId` goes through every check a preparation goes through (the device's
  `commands` policy, confirmation key, command grant and scope, and the gate being answerable from
  a phone) and answers a presentation that is never actionable: `blocked: "option-required"`,
  consequence `ANSWER_CHOOSE_OPTION`, the gate's option ids and no nonce. Nothing is kept or
  recorded for it. A read-only or out-of-scope device gets the usual refusal and no ids. Only
  discovery lists option ids now, and only for a gate whose every option id is one of
  `MOBILE_READABLE_OPTION_IDS` (approve, reject, yes, no, continue, stop, retry, skip): labels never
  leave the desktop, and any other gate is answered there (`not-available`). A preparation now
  also needs an enrolled confirmation key.
- **ios:** The approval screen discovers a gate's options instead of probing with a made-up option
  id, then prepares the chosen option again before it can be confirmed (#476). It offers a gate
  only when it can word every option itself ("Approve", "Reject", ...), and shows no raw ids;
  otherwise, and on a daemon from before protocol 2.172, it says "Answer this one in Orrery on your
  desktop." Cancel is unchanged. The `commands.json` fixtures gain `presentation-options`, a
  presentation of a chosen option lists no options, and `command-cases.json` holds the discovery
  refusals.
