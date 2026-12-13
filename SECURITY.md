# Security policy

plugpanel handles API keys, so it is built to keep them out of places they
could leak:

- Keys are read from the sources you configure (environment, files,
  commands, the OS keychain, OpenCode's store) and only ever injected into the
  environment of the harness process it starts, or printed by
  `plugpanel key <credential>` for the harness's own key commands.
- Config files plugpanel writes contain key *commands* (`plugpanel key ...`),
  never keys. Keys saved with `plugpanel key set` go to the macOS Keychain, the
  Secret Service, or a `0600` file.
- The routing page listens on `127.0.0.1` only, requires a random per-run
  token on every request, refuses non-loopback `Host` headers (DNS
  rebinding), and never sends a key to the page.

## Reporting a vulnerability

Please report security issues privately through
[GitHub security advisories](https://github.com/R3-da/plugpanel/security/advisories/new),
not in a public issue. You should get an answer within a week. Only the
latest release is supported.
