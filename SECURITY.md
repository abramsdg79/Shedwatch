# Security policy

## Reporting a vulnerability

Please report it privately: on the repository's **Security** tab, choose **Report a vulnerability**. Don't open a public issue for it.

Include the commit you are running, how Shedwatch is reached (local network, VPN, reverse proxy), and the steps to reproduce it. Leave out real passwords, device tokens, webhook URLs, addresses and locations.

This is a hobby project maintained in spare time, so there is no guaranteed response time.

## Supported versions

Only the latest commit on `main` gets fixes.

## Running it safely

- Never expose the port directly to the internet. Use a private network, or an HTTPS reverse proxy with a User password set and the proxy listed in `trusted_proxies` (see [Behind a reverse proxy](README.md#behind-a-reverse-proxy)).
- Without a User password, anyone who can reach the dashboard can view it.
- Use long, unique passwords.
- The database also holds the tokens of ESP32 devices in readable form, and so do its backups. Someone with a token who can reach the device can restart it or install firmware signed with its key. Don't expose a device to the internet or port-forward it; use a VPN. See [Security limits](docs/esp32.md#security-limits).
- Private firmware signing keys belong outside the repository; never attach one to a report.
- The config file and the database can contain the Discord webhook; the database holds password hashes and sessions. Keep both, and their backups, private.
