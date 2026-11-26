# Two-role login (Admin and User) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give Shedwatch its own two-role login (shared Admin and User passwords) so the dashboard can face the internet without NetBird's passcode.

**Architecture:** Sessions gain a role. A route layer locks every data API behind any session once a User password exists; config routes need the Admin role. Login rate-limiting learns the real client address from a trusted proxy's `X-Forwarded-For`, and falls back to a capped slow-down (never a lockout) when clients share one address. The Svelte app gets a login gate in front of the tabs and an Access section in Settings.

**Tech Stack:** Rust 2024, axum 0.8, rusqlite, argon2, tokio; Svelte 5, TypeScript, Vitest.

**Spec:** `docs/superpowers/specs/2026-11-26-two-role-login-design.md`

## Global Constraints

- Both roles: sessions last `SESSION_MS` = 30 days from login, fixed (not sliding). Same cookie `shedwatch_session`, `HttpOnly; SameSite=Strict`.
- Passwords: at least `MIN_PASSWORD` = 8 characters (counted as `chars()`, not trimmed). User and Admin passwords must differ, in both directions.
- Writes keep the CSRF guard (`guard_write`: JSON content type + `X-Shedwatch: 1`).
- No User password set ⇒ viewing is open exactly as today. Upgrading must lock no one out.
- When locked, no `/api` route except `/api/auth`, `/api/auth/login`, `/api/auth/setup`, `/api/auth/logout`, `/api/ping` returns 200 without a session. Static files stay public.
- No session where one is needed: **401** `{"error":"log in first"}`. User session on an Admin route: **403** `{"error":"admins only"}`.
- No global lockout on failed logins. Shared-address mode waits at most 5 s.
- Schema migrations are one-way; this adds schema 4.
- Never commit the real NetBird domain or proxy address (see memory: remote access).

## Review Focus

- **A phone's 30-day session expires while the app is open** → the next data call gets 401 and the app shows the login screen, not broken tabs or an endless reconnect loop. Test in Task 6.
- **An existing schema-3 install with an Admin logged in upgrades** → the Admin is still logged in as Admin, the dashboard is still open. Test in Task 2.
- **A client connecting directly (not via the trusted proxy) sends a forged `X-Forwarded-For`** → the header is ignored and the TCP peer is used. Test in Task 3.
- **Installing the PWA on a new phone while locked** → `/`, `/manifest.webmanifest`, `/sw.js`, `/icons/icon-192.png` load without a session. Test in Task 4.
- **A User logs in as Admin from the Settings tab** → the old User session is deleted, not left valid alongside the new Admin one. Test in Task 4.

---

### Task 1: Check what NetBird forwards (operator, no code)

Run on the monitor by the owner; record the result (not the domain or address) for the README in Task 8.

- [ ] **Step 1:** On the monitor, run `sudo tcpdump -A -s0 -i any 'tcp port 8080' | grep -iE 'x-forwarded-for|x-real-ip|forwarded:'` and open the dashboard through the NetBird published address on a phone using mobile data.
- [ ] **Step 2:** Note (a) which header carries the phone's public address, if any, and (b) the source address the requests arrive from (NetBird's proxy). Expected: one `X-Forwarded-For` line with the phone's public IP. If none appears, the install runs in shared-address (slow-down) mode; nothing else in the plan changes.

---

### Task 2: Roles in the store (schema 4)

**Files:**
- Modify: `src/auth.rs` (add `Role`)
- Modify: `src/store.rs` (MIGRATION_4, `SCHEMA_VERSION` = 4, password/session API, tests)
- Modify: `src/main.rs` (`reset_password` message)
- Modify: `src/web.rs` (call-site renames only, so it compiles; behaviour unchanged)

**Interfaces:**
- Produces (in `crate::auth`):
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)] #[serde(rename_all = "lowercase")] pub enum Role { User, Admin }` with `pub fn as_str(self) -> &'static str` (`"user"`/`"admin"`) and `pub fn parse(s: &str) -> Option<Role>`.
- Produces (on `Store`):
  - `pub fn password_hash(&self, role: Role) -> anyhow::Result<Option<String>>`
  - `pub fn set_admin_hash_if_none(&self, hash: &str) -> anyhow::Result<bool>` (unchanged signature)
  - `pub fn set_user_hash(&self, hash: &str) -> anyhow::Result<()>` — insert or replace, and delete all User sessions, in one transaction
  - `pub fn remove_user_hash(&self) -> anyhow::Result<()>` — delete it and all User sessions, one transaction
  - `pub fn delete_sessions(&self, role: Role) -> anyhow::Result<()>`
  - `pub fn put_session(&self, token_hash: &str, role: Role, expires_ms: i64) -> anyhow::Result<()>`
  - `pub fn session_role(&self, token_hash: &str, now_ms: i64) -> anyhow::Result<Option<Role>>` (replaces `session_valid`; still deletes expired rows)
  - `pub fn reset_admin(&self) -> anyhow::Result<()>` — deletes the Admin hash and **every** session; keeps the User hash
  - `admin_hash()` and `session_valid()` are removed.

- [ ] **Step 1: Write the failing tests** in `src/store.rs` tests (replace `admin_and_sessions`):
  - `roles_and_sessions`: `password_hash(Admin)` and `(User)` start `None`; `set_admin_hash_if_none("h1")` true, then false; `set_user_hash("u1")` then `password_hash(User) == Some("u1")`; `put_session("a", Admin, 5_000)` and `put_session("u", User, 5_000)`; `session_role("a", 4_000) == Some(Admin)`, `session_role("u", 4_000) == Some(User)`, `session_role("u", 5_000) == None` (expired); `set_user_hash("u2")` drops `"u"` but keeps `"a"`; `delete_sessions(Admin)` drops `"a"`; `remove_user_hash()` leaves `password_hash(User) == None`.
  - `reset_admin_keeps_user_password`: with both hashes and one session of each role, `reset_admin()` ⇒ Admin hash `None`, User hash still `Some`, both sessions gone.
  - `migration_4_keeps_admin_and_sessions`: build a schema-3 database by running MIGRATION_1..3 with `user_version = 3`, insert `admin(1,'h')` and `sessions('t', 9_000)`; open with `Store::open`; assert `password_hash(Admin) == Some("h")`, `session_role("t", 1) == Some(Admin)`, `user_version == 4`, `password_hash(User) == None`.
- [ ] **Step 2: Run** `cargo test --lib store::` — Expected: FAIL to compile (`Role`, `password_hash` not found).
- [ ] **Step 3: Implement.** Add `Role` to `src/auth.rs`. MIGRATION_4:
  ```sql
  CREATE TABLE passwords (
      role TEXT PRIMARY KEY CHECK (role IN ('admin', 'user')),
      password_hash TEXT NOT NULL
  );
  INSERT INTO passwords (role, password_hash) SELECT 'admin', password_hash FROM admin;
  DROP TABLE admin;
  ALTER TABLE sessions ADD COLUMN role TEXT NOT NULL DEFAULT 'admin';
  ```
  Add `(4, MIGRATION_4)` to the migration loop and bump `SCHEMA_VERSION`. Update the existing migration test that asserts `user_version`. In `src/web.rs`, replace `admin_hash()` with `password_hash(Role::Admin)`, `put_session(h, exp)` with `put_session(h, Role::Admin, exp)`, and `session_valid(..)` with `session_role(..).is_some()` (behaviour unchanged until Task 4). `reset_password` in `src/main.rs` prints: `"Admin password removed (the User password, if set, is kept) and every device logged out. Open the Settings tab to set a new one; it asks for a setup code, which the monitor writes to its log: sudo journalctl -u shedwatch | grep 'setup code'"`.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS, all tests.
- [ ] **Step 5: Commit** `git commit -m "feat(store): password per role and session roles (schema 4)"`

---

### Task 3: Real client address and the shared-address slow-down

**Files:**
- Modify: `src/config.rs` (`HttpConfig.trusted_proxies`)
- Modify: `Cargo.toml` (`ipnet = { version = "2", features = ["serde"] }`, already in the lock as a transitive dependency)
- Modify: `src/auth.rs` (`ClientKey`, `client_key`, limiter shared mode)
- Modify: `src/web.rs` (use `client_key`; `too_many` seconds wording; `file_only.trusted_proxies` in `config_get`)
- Modify: `deploy/config.example.toml` (commented `trusted_proxies` under `[http]`)

**Interfaces:**
- Produces (in `crate::config`): `pub struct HttpConfig { pub bind: String, pub trusted_proxies: Vec<ipnet::IpNet> }`, default empty. A bare address in the file (`"100.64.0.5"`) means a /32 or /128: deserialize each entry as `IpNet`, falling back to `IpAddr` → `IpNet::from`.
- Produces (in `crate::auth`):
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum ClientKey { Known(IpAddr), Shared(IpAddr) }`
  - `pub fn client_key(peer: IpAddr, forwarded_for: &[&str], trusted: &[ipnet::IpNet]) -> ClientKey` — `forwarded_for` is every `X-Forwarded-For` header value in order.
  - `LoginLimiter::check(&self, key: ClientKey, now_ms: i64) -> Result<(), i64>` and `failed(&self, key: ClientKey, now_ms: i64)`, `succeeded(&self, key: ClientKey)` (key type changes from `IpAddr`).
  - `pub const SHARED_MAX_DELAY_MS: i64 = 5_000;` `pub fn shared_delay_ms(failures: usize) -> i64` = `min(5_000, 500 * 2^(failures-1))` for `failures >= 1`, 0 for 0.
- Consumes: `AppState.config.effective.http.trusted_proxies`.

`client_key` rule: if `peer` is not in any `trusted` net ⇒ `Known(peer)` (header ignored). Otherwise split all values on `,`, trim, walk from the rightmost entry leftwards, skip entries that parse and are trusted; the first entry that parses as an `IpAddr` and is not trusted ⇒ `Known(it)`. Nothing usable ⇒ `Shared(peer)`.

Limiter rule: `Known` keys behave exactly as today (5 failures / 15 min ⇒ `Err(wait_s)`). `Shared` keys are never locked out: with `n` failures in the window and the latest at `t`, `check` returns `Err(ceil((t + shared_delay_ms(n) - now) / 1000))` while `now < t + shared_delay_ms(n)`, else `Ok(())`. Old failures fall out of the 15-min window as today.

- [ ] **Step 1: Write the failing tests** in `src/auth.rs` tests:
  - `client_key_ignores_header_from_untrusted_peer`: peer `203.0.113.9`, header `["198.51.100.1"]`, trusted `[100.64.0.0/10]` ⇒ `Known(203.0.113.9)`.
  - `client_key_uses_rightmost_untrusted`: peer `100.64.0.5`, header `["1.1.1.1, 198.51.100.7", "100.64.0.6"]`, trusted `[100.64.0.0/10]` ⇒ `Known(198.51.100.7)`.
  - `client_key_shared_without_usable_header`: peer `100.64.0.5` trusted; headers `[]` and `["garbage"]` and `["100.64.0.6"]` each ⇒ `Shared(100.64.0.5)`.
  - `shared_delay_grows_and_caps`: `shared_delay_ms(0) == 0`, `(1) == 500`, `(2) == 1_000`, `(4) == 4_000`, `(5) == 5_000`, `(50) == 5_000`.
  - `shared_mode_slows_never_locks`: 20 failures on `Shared(A)` at t=0..19 000 step 1 000; `check(Shared(A), 19_000)` is `Err(5)`; `check(Shared(A), 24_000)` is `Ok(())`.
  - Existing limiter tests keep passing with `ClientKey::Known(..)` keys.
  - In `src/config.rs` tests: `[http]\ntrusted_proxies = ["100.64.0.5", "100.64.0.0/10"]` parses to two nets; omitted ⇒ empty; `"nonsense"` ⇒ load error.
- [ ] **Step 2: Run** `cargo test --lib auth:: config::` — Expected: FAIL to compile.
- [ ] **Step 3: Implement** the interfaces above. In `src/web.rs`, replace `client_ip` with `fn client(s: &AppState, ext: &Extensions, h: &HeaderMap) -> ClientKey` using `client_key`, and log `tracing::debug!(?key, "login client")` once per login attempt (no header values beyond the key). `too_many(wait_s)` says `"too many failed attempts; try again in {n} s"` when `wait_s < 60`, else the existing minutes wording.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "feat(auth): trusted proxies and a shared-address slow-down instead of lockout"`

---

### Task 4: Roles in the API, viewing lock, User password management

**Files:**
- Modify: `src/web.rs` (router split, middleware, auth handlers, new routes, tests)
- Modify: `deploy/update.sh` (check `/api/ping`)

**Interfaces:**
- Consumes: Task 2 store API and `Role`; Task 3 `client`.
- Produces (HTTP):
  - `GET /api/ping` (public) ⇒ `{"ok":true}`.
  - `GET /api/auth` ⇒ `{"setup_needed": bool, "locked": bool, "role": "admin" | "user" | null}` (`logged_in` is removed). `locked` = a User password exists.
  - `POST /api/auth/login` `{password}` ⇒ checks Admin hash then User hash (Admin wins); success starts a session with that role and **deletes the session the request presented, if any**. No hash of either role ⇒ 409 `"no password is set yet"`.
  - `POST /api/auth/setup` additionally refuses a password equal to the User password: 400 `"the admin password must be different from the User password"` (checked after the setup code, before hashing; uses `verify_password` against the User hash).
  - `PUT /api/auth/user-password` (Admin, guarded) `{password}` ⇒ 400 `"the password must be at least 8 characters"`, 400 `"the User password must be different from the admin password"`, else `set_user_hash` ⇒ `{"ok":true}`.
  - `DELETE /api/auth/user-password` (Admin, guarded) ⇒ `remove_user_hash` ⇒ `{"ok":true}`.
  - `DELETE /api/auth/user-sessions` (Admin, guarded) ⇒ `delete_sessions(User)` ⇒ `{"ok":true}`.
  - Read routes (`latest`, `forecast`, `live`, `history`, `events`, `energy`, `settings`, `settings/history`, `health`, `info`) and the `/api/{*rest}` 404 sit behind `require_viewer`: when `locked` and no valid session ⇒ 401 `"log in first"`.
  - `/api/config`, `/api/config/{section}`, `/api/config/discord/test` and the three new User-password routes use `require_admin`: no session ⇒ 401 `"log in first"`; User ⇒ 403 `"admins only"`.
- Produces (Rust, `src/web.rs`): `fn session_role(s: &AppState, h: &HeaderMap) -> Option<Role>`, `fn require_admin(s: &AppState, h: &HeaderMap) -> Result<(), Response>`, `async fn require_viewer(State(s): State<AppState>, req: Request, next: Next) -> Response` applied with `route_layer(axum::middleware::from_fn_with_state(..))` on a sub-router of the read routes. Store errors in either check ⇒ 500 via `internal`.

- [ ] **Step 1: Write the failing tests** in `src/web.rs` tests (update `auth_setup_once_then_login` for the new `/api/auth` shape). Helper `set_user(f, admin_cookie, pw) -> Res` sends the PUT.
  - `viewing_open_until_user_password_set`: fresh fixture, `GET /api/latest` ⇒ 200; `/api/auth` ⇒ `locked: false, role: null`.
  - `locked_routes_need_a_session`: set admin + User password; **for every path in `READ_PATHS`** (const list: `/api/latest`, `/api/forecast`, `/api/live`, `/api/history`, `/api/events?from=0&to=1`, `/api/energy?edges=0,86400`, `/api/settings`, `/api/settings/history?from=0&to=1`, `/api/health?from=0&to=1`, `/api/info`, `/api/nope`) without a cookie ⇒ 401; with the User cookie ⇒ not 401 (the `/api/live` check reads only the status line).
  - `every_api_route_is_classified`: build the router, and for each `/api` path in `READ_PATHS ∪ ADMIN_PATHS ∪ PUBLIC_PATHS` assert the expected status without a session when locked (`PUBLIC_PATHS` = `/api/auth`, `/api/ping`; `/api/auth/login|setup|logout` reachable, not 401). Also assert that the number of `.route("/api` calls in `include_str!("web.rs")` equals the number of distinct route paths covered by the three lists, so a new route without a classification fails this test.
  - `pwa_files_public_when_locked`: locked, no cookie: `/`, `/manifest.webmanifest`, `/sw.js`, `/icons/icon-192.png` are not 401.
  - `user_cannot_change_settings`: User cookie on `GET /api/config` ⇒ 403 `admins only`; on `PUT /api/auth/user-password` ⇒ 403.
  - `login_picks_role_and_replaces_old_session`: login with the User password ⇒ `/api/auth` `role: "user"`; login with the admin password sending the User cookie ⇒ `role: "admin"` for the new cookie, and the old User cookie now gets 401 on `/api/latest`.
  - `user_password_rules`: 7-char ⇒ 400; equal to admin ⇒ 400 with the exact message; valid ⇒ 200 and `/api/auth` `locked: true`.
  - `changing_user_password_logs_users_out`: User cookie works; PUT a new User password ⇒ old User cookie 401; admin cookie still 200.
  - `log_out_all_users_and_remove`: `DELETE /api/auth/user-sessions` ⇒ User cookie 401, admin unaffected; `DELETE /api/auth/user-password` ⇒ `/api/latest` without cookie 200.
  - `admin_setup_refuses_user_password`: set User hash directly via `store.set_user_hash(hash_password("sharedpass1"))`, `reset_admin`, setup with `"sharedpass1"` and a valid code ⇒ 400 with the exact message.
  - `ping_is_public`: locked, `/api/ping` ⇒ 200 `{"ok":true}`.
- [ ] **Step 2: Run** `cargo test --lib web::` — Expected: FAIL (routes and fields missing).
- [ ] **Step 3: Implement** the interfaces above. Login verifies up to two hashes inside the same hash permit and limiter check as today. In `deploy/update.sh` change the readiness URL from `$URL/api/latest` to `$URL/api/ping`.
- [ ] **Step 4: Run** `cargo test` and `cargo clippy --all-targets -- -D warnings` — Expected: PASS, no warnings. Run `bash -n deploy/update.sh` — no output.
- [ ] **Step 5: Commit** `git commit -m "feat(web): User and Admin roles, viewing lock and User password management"`

---

### Task 5: Live stream ends when its session does

**Files:**
- Modify: `src/web.rs` (`live` handler, tests)

**Interfaces:**
- Consumes: `session_role`, `Store::password_hash(Role::User)`.
- Produces: `const LIVE_RECHECK: Duration = Duration::from_secs(60);`. `live` takes `HeaderMap`; every `LIVE_RECHECK` it re-evaluates "locked and no valid session" and ends the stream when true. Unlocked installs never end the stream this way. Stream mechanics (merge with an interval, a `take_while` on a shared flag, etc.) are the implementer's call; no new crate.

- [ ] **Step 1: Write the failing test** `live_stream_ends_after_users_logged_out` (`#[tokio::test(start_paused = true)]`): locked fixture, open `/api/live` with the User cookie, send one tick and read it; `store.delete_sessions(Role::User)`; `tokio::time::advance(LIVE_RECHECK + 1s)`; the body yields `None` (ended) within the next poll. Second test `live_stream_stays_open_when_unlocked`: unlocked, advance `3 * LIVE_RECHECK`, send a tick, it arrives.
- [ ] **Step 2: Run** `cargo test --lib web::tests::live_` — Expected: FAIL (stream never ends).
- [ ] **Step 3: Implement** as above.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "feat(web): end the live stream when its session is revoked"`

---

### Task 6: Login gate in the web app

**Files:**
- Create: `web/src/lib/session.svelte.ts`, `web/src/lib/session.svelte.test.ts`
- Create: `web/src/components/LoginScreen.svelte`
- Create: `web/src/Dashboard.svelte` (today's `App.svelte` body, unchanged in behaviour)
- Modify: `web/src/App.svelte` (gate only), `web/src/lib/api.ts`, `web/src/lib/live.svelte.ts`, `web/src/lib/settingsApi.ts`, `web/src/lib/settingsApi.test.ts`

**Interfaces:**
- Produces (`settingsApi.ts`): `export type Role = 'admin' | 'user'`; `export interface AuthStatus { setup_needed: boolean; locked: boolean; role: Role | null }`; new calls `setUserPassword(password: string)` (PUT `/api/auth/user-password`), `removeUserPassword()` (DELETE same), `logoutUsers()` (DELETE `/api/auth/user-sessions`).
- Produces (`session.svelte.ts`): `export const session: { status: AuthStatus | null; error: string | null }` (a `$state` object); `export function loadSession(): Promise<void>` (coalesced; sets `status` or `error`); `export function unauthorized(): void` (calls `loadSession`); `export function canView(s: AuthStatus | null): boolean` = `s !== null && (!s.locked || s.role !== null)`.
- Produces (`live.svelte.ts`): `export function startLive(): void` — idempotent; the module no longer starts the stream on import.
- Consumes: `/api/auth` shape from Task 4.

Behaviour: `App.svelte` calls `loadSession()`; shows "Loading…" while `status` is null (or the error with a Retry button), `LoginScreen` when `!canView(status)`, else `Dashboard`. `Dashboard.svelte` calls `infoStore.load()` and `startLive()` on mount. `getJson` in `api.ts` calls `unauthorized()` before throwing on 401. In `live.svelte.ts`, after the stream errors, call `loadSession()` before scheduling the retry, and don't reconnect while `!canView(session.status)`. `LoginScreen`: app name heading "Shedwatch", one password field (`autocomplete="current-password"`), "Log in" button, the server's error text, then `loadSession()` on success.

- [ ] **Step 1: Write the failing tests** in `session.svelte.test.ts`: `canView(null) === false`; `canView({setup_needed:false, locked:false, role:null}) === true`; `canView({..., locked:true, role:null}) === false`; `canView({..., locked:true, role:'user'}) === true`. With fetch stubbed to return a locked/no-role status, `await loadSession()` sets `session.status.locked === true`. A stubbed 401 from `api.latest()` makes the next `session.status` come from a fresh `/api/auth` fetch (assert the fetch mock was called with `/api/auth`). In `settingsApi.test.ts`: `setUserPassword('longenough')` sends PUT `/api/auth/user-password` with body `{"password":"longenough"}` and the guard headers; `logoutUsers()` sends DELETE `/api/auth/user-sessions`.
- [ ] **Step 2: Run** `cd web && npx vitest run src/lib/session.svelte.test.ts src/lib/settingsApi.test.ts` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** as above.
- [ ] **Step 4: Run** `cd web && npm test && npm run check` — Expected: all tests pass, 0 errors.
- [ ] **Step 5: Commit** `git commit -m "feat(web): login screen when viewing is locked"`

---

### Task 7: Settings tab for both roles, and the Access section

**Files:**
- Create: `web/src/components/settings/AccessSettings.svelte`
- Modify: `web/src/tabs/SettingsTab.svelte`

**Interfaces:**
- Consumes: `session`, `loadSession` (Task 6); `settingsApi.setUserPassword/removeUserPassword/logoutUsers`.

Behaviour:
- `SettingsTab` uses `auth.role === 'admin'` where it used `auth.logged_in`. For `role === 'user'`: the existing login form with the hint "You're logged in to view. Log in as admin to change settings." plus a "Log out" button. For `role === null` the existing behaviour. After login or logout, call `loadSession()` as well as `refresh()`, so the app gate updates.
- `AccessSettings` (shown first in the admin view, styled like the other sections with `SectionHead`):
  - Status line: `"Dashboard is open to anyone who can reach it."` when `!locked`, else `"Viewing needs a login."`
  - Form: "User password" and "Confirm" (`autocomplete="new-password"`, `minlength=8`), button "Set User password" / "Change User password". Mismatch ⇒ "The passwords don't match." Hint under the button when locked: "Changing it logs out every User device."
  - When locked: "Log out all User devices" button, and "Remove User password" behind `confirm("Remove the User password? Anyone who can reach the address will be able to see the dashboard.")`.
  - Each action shows the server error inline and reloads the session on success. No restart is involved.

- [ ] **Step 1: Write the failing test.** If the project has no component tests, put the logic in a tested helper: add `export function accessStatusText(locked: boolean): string` to `web/src/lib/settingsForm.ts` with tests in `settingsForm.test.ts` asserting both exact strings above.
- [ ] **Step 2: Run** `cd web && npx vitest run src/lib/settingsForm.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** the helper, `AccessSettings.svelte` and the `SettingsTab` changes.
- [ ] **Step 4: Run** `cd web && npm test && npm run check`, then `make build` and run the app against the simulator (`run` skill): with no User password the dashboard opens; set one as admin; in a private window the login screen appears; the User password logs in and Settings shows the "Log in as admin" form; "Log out all User devices" sends the private window back to the login screen within about a minute. Expected: all as described.
- [ ] **Step 5: Commit** `git commit -m "feat(web): Access section and a Settings view for Users"`

---

### Task 8: README

**Files:**
- Modify: `README.md`

- [ ] **Step 1:** Update:
  - **Settings tab:** the two passwords, which role does what, the 30-day login for both, the Access section, `reset-password` keeping the User password.
  - **Install on a phone:** a locked dashboard shows a login screen first; log in once per phone, then again every 30 days.
  - **New "Behind a reverse proxy" note under Configure:** set `[http] trusted_proxies`. With the real client address, 5 wrong passwords lock out that device for 15 min. Without it, wrong passwords slow everyone's next attempt (up to 5 s), never lock out. Say which mode NetBird gave (from Task 1) without naming the domain or address. Remove the old "behind a reverse proxy, everyone coming through it counts as one device" sentence.
  - **Upgrading:** schema 4 adds roles to passwords and sessions.
- [ ] **Step 2:** Run `grep -n "netbird\|\.netbird\." README.md` and check that no real domain or address appears.
- [ ] **Step 3: Commit** `git commit -m "docs: two-role login, trusted proxies and schema 4"`
