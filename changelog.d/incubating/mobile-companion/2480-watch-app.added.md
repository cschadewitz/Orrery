- **ios:** A view-only Apple Watch app comes with the iPhone app (#2480). It shows how many things
  wait on you, what they are and the latest runs, read by the iPhone when the Watch app opens or
  you tap Refresh. The Watch holds no credential and never connects to a daemon; between launches
  it keeps only the count and when it was read, and shows it for at most 15 minutes. It cannot
  answer or cancel anything. Starting the iPhone app in the background while the phone is locked no
  longer counts as an unreadable credential, so it never forgets the pairing.
