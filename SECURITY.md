# Security policy

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x | Yes |

## Reporting a vulnerability

Report vulnerabilities privately through [GitHub private vulnerability reporting](https://github.com/marco-brunetti/readyourvid/security/advisories/new). Open the repository's Security tab and choose Report a vulnerability. This requires GitHub private vulnerability reporting to be enabled on the public repository. Do not open a public issue for a vulnerability, and do not include exploit details in a public issue.

## Security model

- Credentials are local-only. API keys and OAuth tokens live in `readyourvid.toml`, `~/.readyourvid/config.toml`, optional profiles, or `<config>.auth.json` with owner-only permissions. They are never logged, committed, or exposed to the WebView.
- On Android, the config and auth record live in app-private storage excluded from backup, and cleartext WebView traffic is limited to loopback.
- The local web server binds `127.0.0.1` by default and has no authentication. Binding to another interface with `--host 0.0.0.0` exposes the server to anyone on that network, as the startup warning states. OAuth routes require a loopback `Host` and a server bound to `127.0.0.1`.
- `yt-dlp` runs locally with the arguments you pass, including through `--yt-dlp-arg`. Review custom arguments before sharing a server on a network.
