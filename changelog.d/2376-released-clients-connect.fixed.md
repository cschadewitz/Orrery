- **daemon:** Apps and CLIs from 0.9.1 and earlier can connect to a 0.10 server again. In
  0.10.0-rc.1 they failed with an invalid handshake, because the server announced a capability
  they do not know. New clients now ignore such names.
