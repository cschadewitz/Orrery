- **daemon:** Gate answers stay on the desktop until a phone-safe gate format exists (#476,
  protocol 2.172). A gate's question, option ids and labels are its workflow author's text, and an
  id such as `approve` or `yes` promises nothing about what the option does, so the daemon cannot
  verify that a phone would show the same decision as the desktop. Every `answer` preparation from
  a phone, with an option or without one, is now `blocked: "not-available"` with no option ids, no
  labels and no nonce; a daemon from 2.124 to 2.171 offered any gate with declared options. The
  rule is one predicate, `phoneSafeGate`, which answers false for every gate today.
  `mobile.commandPrepare` takes an `answer` with no `optionId` (option discovery) and checks it like
  any preparation; its `option-required` answer (consequence `ANSWER_CHOOSE_OPTION`, the options,
  no nonce) is in the contract for a future phone-safe gate format, and no daemon offers it yet. A
  preparation now also needs an enrolled confirmation key. Cancel is unchanged.
- **ios:** The approval screen no longer offers a gate's options: it says "Answer this one in
  Orrery on your desktop." and sends no answer preparation, and an answer presentation is never
  confirmable on the phone (#476). Cancel is unchanged. The `commands.json` fixtures gain
  `presentation-options` (option discovery's shape, for later), a presentation of a chosen option
  lists no options, and `command-cases.json` holds the discovery refusals.
