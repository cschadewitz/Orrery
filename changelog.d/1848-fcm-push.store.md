`auth/device-push.json` entries now name their push service (`"provider": "apns"` or `"fcm"`,
#1848). An entry written before has none and reads as APNs, so existing iPhone addresses keep
working with no migration. A daemon from before this reads an FCM entry as no address and sends
nothing to it. `auth/mobile-outbox.json` health gains optional `acceptedBy` and `lastErrorReason`. Each
`auth/device-push.json` entry also gains `generation`, and the file a top-level `generation`
high-water mark; an entry or file without them reads as generation 0, with no migration, and an
older daemon ignores both.
