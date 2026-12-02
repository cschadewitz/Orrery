- **integrations, protocol:** The JEV endpoint (construction and restoration) and the
  daemon's WebSocket URL drop trailing `/` characters with a single linear pass instead of a
  regular expression whose time grew with the square of a long run of slashes. Endpoints
  resolve exactly as before.
