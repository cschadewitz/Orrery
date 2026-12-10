# Fixtures moved

The synthetic fixtures that lived here are now the shared fixtures of the mobile read contract:
[packages/protocol/fixtures/mobile-v1/](../../../../../packages/protocol/fixtures/mobile-v1/README.md).
They were reshaped on the way to match the contract as built (`packages/protocol/src/mobile.ts`),
and that README lists the differences.

[validate.py](../validate.py) and [schema-v1.json](../schema-v1.json) describe the draft shapes
and are kept as a record. They no longer have fixtures to read; the protocol package's tests
replace them.

`mobile-v1` is canonical. The Android consumer, which read this folder by path, switches to
`packages/protocol/fixtures/mobile-v1/` and its field names once the contract merges; nothing
should read this folder for fixtures again.
