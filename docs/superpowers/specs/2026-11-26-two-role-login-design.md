# Two-role login (Admin and User) — design

## Intent

The dashboard is reachable from the internet through a NetBird "published
service". Today the only lock in front of it is NetBird's passcode, which
times out daily, so the owner re-enters it every day. Viewing in Shedwatch
itself is open to anyone who reaches it; only the Settings tab asks for the
admin password.

Give Shedwatch its own login so the NetBird passcode can be removed. Once it
is, **Shedwatch is the only thing between the internet and the data**, so
every route that returns data must need a login.

Expected use: one household, up to 5–10 people.

## Goals

- Two roles, each with one shared password:
  - **Admin**: sees everything and can change settings (as today).
  - **User**: sees everything, changes nothing.
- Both logins last **at most 30 days**, counted from login (fixed, not
  sliding; same as today's admin session).
- Once a User password is set, the whole dashboard (every data API, including
  the live stream) needs a login with either role.
- The admin sets, changes and removes the User password in the Settings tab.
- Removing the NetBird passcode is safe: a stranger guessing passwords cannot
  lock the household out.

## Non-goals

- No per-person accounts, usernames, email resets, 2FA or OAuth.
- No change to Discord alerts.
- No native-app token auth (a later step; cookies stay).

## Anti-goals

- Upgrading must not lock anyone out: an install with no User password set
  behaves exactly as today (viewing open).
- No route may return inverter data, events, settings or forecast data
  without a valid session while viewing is locked. Missing one is the main
  failure this design guards against.
- `deploy/update.sh` must keep working (it currently checks `/api/latest`
  without logging in).
- A failed-login lockout must not be triggerable for everyone by one
  attacker behind the shared NetBird address.

## Constraints (from the code today)

- `src/auth.rs`: Argon2 hashing, 64-hex session tokens stored as SHA-256,
  `LoginLimiter` (5 failures / 15 min per client IP), `SetupCode` (one-time
  code from the log for the first admin password), `SESSION_MS` = 30 days.
- `src/web.rs`: cookie `shedwatch_session`, `HttpOnly; SameSite=Strict`;
  writes must be JSON with `X-Shedwatch: 1` (`guard_write`), which is the
  CSRF defence; `client_ip` uses the TCP peer only.
- `src/store.rs`: schema 3 has `admin(id=1, password_hash)` and
  `sessions(token_hash, expires_ms)`. Migrations are one-way and numbered;
  `update.sh` backs up the database first.
- `shedwatch reset-password` (run as the service user) deletes the admin
  password and all sessions.
- Static files (index, JS, CSS, icons, manifest, `sw.js`) are embedded and
  served by the fallback handler; they hold no data.

## Approaches

1. **Two shared role passwords** (chosen). One Admin and one User password;
   each session records its role. Smallest change, fits a household.
2. **One account per person** with name, password and role. Lets you remove
   one person without affecting others, at the cost of account management
   screens and much more to build and test. Not worth it at 5–10 people.
3. **External auth proxy** (Authelia or similar) in front. More
   infrastructure to run; essentially the NetBird setup again.

The owner chose 1, with both roles limited to 30-day sessions.

## Design

### Storage (schema 4)

- A table of role passwords holding at most one Admin and one User hash
  (the existing `admin` row migrates to the Admin entry).
- `sessions` gains a `role` column; sessions that exist at migration are
  Admin (only admins could log in before).
- Store functions to set/remove the User hash and to delete all sessions of
  one role.

Exact table shape is the builder's call.

### Login

- The login form has **one password field, no role picker**. The server
  checks it against the Admin hash, then the User hash, and starts a session
  with the role that matched. Admin wins if both did; to prevent that
  ambiguity, setting a User password equal to the Admin password is refused.
- Rate limiting and the one-at-a-time hash permit apply as today. A login
  attempt costs up to two Argon2 verifies.
- Sessions: 30 days fixed from login, both roles, same cookie.
- `/api/auth` (status) reports: whether admin setup is needed, whether
  viewing is locked (a User password exists), and the current session's role
  (none / user / admin).

### What needs what

| Route | No User password set | User password set |
|---|---|---|
| Static files, manifest, icons, `sw.js` | public | public |
| `/api/auth`, `/api/auth/login`, `/api/auth/setup`, `/api/auth/logout` | public | public |
| New `/api/ping` (liveness, returns `{"ok":true}`, no data) | public | public |
| All other read APIs (`latest`, `live`, `history`, `events`, `energy`, `settings`, `settings/history`, `health`, `info`, `forecast`) | public | User or Admin |
| `/api/config*`, Discord test, User-password management | Admin | Admin |

Enforce the "User or Admin" rule in one place (a middleware or layer over
the read routes), not per handler, so a new route can't be forgotten. Add a
test that walks every registered `/api` route and checks it is refused
without a session when viewing is locked, except the public ones above.

### Status codes

No session (or an expired one) where a login is needed: **401**, and the
front end shows the full-page login. A User session on an Admin-only route:
**403**, so a User stays on the dashboard and Settings shows the admin login
form. (Design call.)

### Live stream

`/api/live` checks the session at connect. While open, it re-checks about
once a minute (interval is the builder's call) and ends the stream if the session has expired or been
deleted, so "log out all User devices" and password changes also cut off
open dashboards.

### Settings tab: new "Access" section (Admin only)

- Status line: "Dashboard is open to anyone who can reach it" (no User
  password) or "Viewing needs a login".
- Set / change the User password (min 8 characters, not equal to the Admin
  password). Changing it logs out all User devices.
- "Log out all User devices".
- Remove the User password, behind a confirm ("anyone who can reach the
  address will be able to see the dashboard"). Logs out all User devices.

### Front end

- When `/api/auth` says viewing is locked and there is no session, or any API
  call returns 401, show a full-page login screen instead of the tabs.
- A User sees all five tabs. The Settings tab, for a User, shows the existing
  admin login form ("Log in as admin to change settings"); logging in there
  replaces the User session with an Admin one.
- A "Log out" control is reachable for both roles.
- `sw.js` is unchanged (it never caches and ignores API calls).

### Client address behind NetBird

- New file-only setting `[http] trusted_proxies = ["<ip>", ...]` (empty by
  default). When the TCP peer is in the list, the client address for rate
  limiting is the rightmost `X-Forwarded-For` entry that is not itself a
  trusted proxy; otherwise the peer address, as today.
- `trusted_proxies` entries may be single addresses or CIDR ranges.
- **When clients can be told apart** (a real per-client address): the
  per-client lockout works as today (5 failures / 15 min).
- **When they can't** (the peer is a trusted proxy but sent no usable
  `X-Forwarded-For`, or no proxy is configured and everyone arrives from one
  address): **slow down instead of locking out** (owner's choice). Each
  recent failure from that address adds a delay before the next attempt is
  checked, growing up to a few seconds, and decaying as the failures age out
  of the window. A guesser is held to about one try every 5 s (roughly 700 an
  hour), so in this mode the User and Admin passwords should be long and not
  guessable; the household still gets in, at worst after a short wait (a
  determined attacker retrying the moment each wait ends can make that take a
  few attempts). Exact curve and cap are the builder's call
  (aim: a correct password after an attack waits no more than about 5 s).
- No global lockout on failed logins: it would let one attacker lock everyone
  out again, which is the problem being fixed.
- Removing the NetBird passcode does **not** depend on the header: with or
  without it, nobody can be locked out. The first task of the plan still
  checks what NetBird actually sends (log the header once at debug level, or
  inspect a request) so the README can say which mode applies.

### Admin password reset

`shedwatch reset-password` still removes only the Admin password, and still
deletes every session (both roles). The User password is kept. When the Admin
password is set again (setup code flow), it may not equal the User password,
for the same reason the User password may not equal the Admin one. (Design
call.)

### `update.sh`

Its "is it serving" check moves from `/api/latest` to `/api/ping`.

## Rollout for this install

1. Deploy, find NetBird's proxy address, set `trusted_proxies`, restart.
2. Check whether logins from two devices are told apart (per-client
   lockout) or share one address (slow-down mode). Either is safe.
3. Set the User password in Settings, log in on each phone.
4. Remove the passcode from the NetBird published service.

## Left to the builder

- Table shape and names for role passwords; middleware mechanics in axum.
- Wording and layout of the login screen and the Access section, following
  the existing Settings sections.
- README updates (Settings tab, Install on a phone, a NetBird note, schema 4
  in the Upgrading section).
- Tests: store migration from schema 3 (admin row and sessions keep working
  as Admin), role checks per route, the route-walk test, XFF handling with
  and without a trusted peer (including CIDR), the slow-down mode (delay
  grows, caps, decays; never refuses outright), User password rules, the live stream ending on
  revocation, `reset-password` keeping the User password.
