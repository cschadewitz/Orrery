- **ios:** The iPhone app answers a waiting durable gate with one of its declared options and
  cancels a run, once the owner allows commands for the phone (#476). At pairing the phone now
  makes a second Secure Enclave key, the confirmation key, with user-presence access control, and
  registers it as `confirmKey`, covered by the claim's proof. Each command is presented by the
  daemon first and shown on a confirm sheet (host, run, step, input, option and what it does);
  confirming signs the exact command with the confirmation key, which asks for Face ID or the
  passcode. The signed command is stored in the Keychain before it is sent, so a lost answer is
  looked up by the same id and never sent as a new command; after a relaunch it is only looked up.
  A phone left view only says how to allow commands, and one paired before commands says to pair
  again. A notification tap never acts. The `commands.json` fixtures gain a cancel presentation
  and a `requested` receipt, and `command-cases.json` holds the command results' refusals for
  every consumer.
