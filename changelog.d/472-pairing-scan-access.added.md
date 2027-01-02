- **app:** Settings › Devices stops drawing a pairing QR code once its payload expires, on the
  app's own clock, and says the code expired instead of waiting for the next list read (#472).
- **ios:** Pairing always shows **Scan pairing code**. The camera is asked for when it is first
  tapped; where the scanner cannot open (camera not allowed, or no camera scanner, as in the
  simulator) the button is disabled with the reason under it, and pasting the pairing text stays
  available. A scanned code goes through the same reader as pasted text (#472).
