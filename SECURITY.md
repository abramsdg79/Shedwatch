# Security policy

## Reporting a vulnerability

Please report it privately: on the repository's **Security** tab, choose **Report a vulnerability**. Don't open a public issue for it.

Include the commit you are running, how Shedwatch is reached (local network, VPN, reverse proxy), and the steps to reproduce it. Leave out real passwords, webhook URLs, addresses and locations.

This is a hobby project maintained in spare time, so there is no guaranteed response time.

## Supported versions

Only the latest commit on `main` gets fixes.

## Running it safely

- Never expose the port directly to the internet. Use a private network, or an HTTPS reverse proxy with a User password set and the proxy listed in `trusted_proxies` (see [Behind a reverse proxy](README.md#behind-a-reverse-proxy)).
- Without a User password, anyone who can reach the dashboard can view it.
- Use long, unique passwords.
- The config file and the database can contain the Discord webhook; the database also holds password hashes and sessions. Keep both, and their backups, private.
