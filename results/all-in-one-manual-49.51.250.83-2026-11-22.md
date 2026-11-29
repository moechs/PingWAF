# All-in-one manual binary install test — 49.51.250.83 (2026-11-22)

Host: Ubuntu 26.04, amd64, 1930 MiB RAM, PostgreSQL 18 on 5432.
Release: PingWAF v0.32.40 (db59087e), full binary from the GitHub release tarball.
Prior state: agent-only 0.32.40 installed and registered; Docker PingWAF removed.

## Procedure

1. Stopped/disabled the agent, backed up `/etc/pingwaf`, binary and unit to
   `/home/ubuntu/pingwaf-agent-backup-20261122-025114.tgz`, removed the agent
   ACME drop-in.
2. Followed `docs/quick-start.md` Path 3 literally: download tarball + sha256,
   extract, install binary, create user/dirs, copy unit/config, create drop-in,
   start with systemd.
3. Created `pingwaf_manual` DB and set the config `db_url` to it; the example
   config's default DB was left as the template.
4. Verified healthz, version, login, forced password change, site creation,
   HTTP proxy, restart.

## Defects found

| # | Severity | Defect | Evidence | Fix |
|---|---|---|---|---|
| 1 | Blocker | Path 3 step 3 copies `pingwaf.service` from the extraction root; the archive stores it in `pingwaf-linux-amd64/`. | `cp: cannot stat 'pingwaf.service': No such file or directory` | Docs now copy `pingwaf-linux-amd64/pingwaf.service`. |
| 2 | High | Drop-in uses `PINGWAF_DATABASE_URL`; the binary reads `PINGWAF_DB_URL`. A non-default DB URL is silently ignored. | With `PINGWAF_DATABASE_URL=...:5999/...` the server started against the config's `pingwaf_manual` DB; with `PINGWAF_DB_URL` it used `pingwaf_env`. | Docs use `PINGWAF_DB_URL` and state the other name is not read. |
| 3 | High | Example config `cache_dir = "./data/cache"`; the shipped unit has no `WorkingDirectory`; systemd cwd `/` + `ProtectSystem=strict` → `/data/cache` is read-only. | `WARN pingwaf_agent::cache: Failed to create cache directory ... Read-only file system (os error 30)` on every start. | Unit adds `WorkingDirectory=/var/lib/pingwaf`; config comments; docs explain. |
| 4 | Medium | Path 3 `useradd` is not idempotent; reinstall/agent-to-all-in-one fails. | `useradd: user 'pingwaf' already exists` (exit 9). | Docs use `id -u pingwaf ... || useradd ...`. |
| 5 | Medium | Path 3/Deployment step install `postgresql-16`; Ubuntu 26.04 only ships `postgresql-18`. | `apt-cache policy postgresql-16` empty; only `postgresql-18` available. | Docs install `postgresql` and note distro versions; PG setup idempotent. |
| 6 | High | Manual example config seeds known `admin_password = "pingwaf123"`; docs Path 3 step 4 does not tell the operator to change it before start, while step 7 claims there is no built-in default. | Login with `pingwaf123` returned 200; first site create returned 403 `password_change_required`; `must_change=true`. | Docs tell to change `admin_password`/set `PINGWAF_ADMIN_PASSWORD` before start; example config comment. |
| 7 | Medium | Manual install does not create `PINGWAF_SECRET_KEY`/`/etc/pingwaf/pingwaf.env`; sealed credentials silently remain clear text. | Removing the prior agent's env file still started the service; no secret warning. | Docs add generation of `/etc/pingwaf/pingwaf.env` 0600 with 32-byte key. |
| 8 | Medium | Manual unit has no mimalloc env; 1930 MiB host logs allocator warning and keeps the 1 GiB default first arena. | `allocator WARN ... MIMALLOC_ARENA_RESERVE is not set ...`. | Unit comment + docs `systemctl edit` values; install.sh already computes. |
| 9 | Medium | Switching an existing agent host to all-in-one reuses `/var/lib/pingwaf/cache`; the fail-open snapshot from another control plane was loaded (4 sites/2 certs) before the local control plane pushed. | `data plane: starting reverse proxy with 4 site(s) ... certificates=2` while the local DB had one site; later `Updated rule cache ... sites=1`. | Docs tell to move the old agent cache aside; manual unit's `WorkingDirectory` now uses `/var/lib/pingwaf/data/cache`. |
| 10 | Medium | Example config binds dashboard/gRPC on `0.0.0.0` by default, unlike install.sh's loopback default; known admin password is exposed before change. | `admin_addr = "0.0.0.0:9080"`; listener on 0.0.0.0. | Config defaults to `127.0.0.1`; docs say use 0.0.0.0 only behind proxy/remote agents. |

## Verification after fixes (host patched)

- Unit `WorkingDirectory=/var/lib/pingwaf`; config `admin_addr/grpc_addr=127.0.0.1`; drop-in `PINGWAF_DB_URL`; allocator env 256 MiB.
- `systemctl restart pingwaf` → active; no `Failed to create cache directory`, no allocator WARN.
- `/healthz` 200; `/api/v1/version` 0.32.40; login with changed admin password 200.
- Site `manual-test.example.test` (upstream `127.0.0.1:18080`) created 201; `curl -H Host` → HTTP 200; restart → HTTP 200.
- Dashboard/gRPC now loopback-only; 80/443 still bound by pingwaf.

## Remaining

- The v0.32.40 release tarball still contains the old unit/config. The fixes are in the repository; a new release (e.g. v0.32.41) is needed for the tarball assets. The host was patched manually for verification.
- The test host's admin password was changed to `Manual-0.32.40!`; the example config still says `pingwaf123` for future seeds. The test DB is `pingwaf_manual`; an unused `pingwaf_env` DB was created for the env-name test.
- Docker PingWAF containers were removed earlier; volumes remain (not used by this install).

## Repository fixes

- `pingwaf.service`: added `WorkingDirectory=/var/lib/pingwaf` and a commented
  mimalloc arena example for manual units.
- `pingwaf.toml`: dashboard/gRPC default to loopback; documented the relative
  cache directory and the seeded admin password.
- `docs/quick-start.md` Path 3: correct service path, idempotent user and
  PostgreSQL setup, distribution PostgreSQL package, `PINGWAF_DB_URL`, admin
  password/secret-key guidance, cache/allocator/stale-cache notes.
- `docs/deployment.md`: same manual-install notes and idempotent PostgreSQL.
- `docs/zh/deployment.md`, `site/src/content/docs/{en,zh}/deployment.md`:
  manual tarball/unit/cache/env notes.
- `CHANGELOG.md`: Unreleased manual-install fixes.

## v0.32.41 retest (2026-11-22 03:19 CST)

- Release: https://github.com/shuaiZend/PingWAF/releases/tag/v0.32.41
  (`5cb8a1de`), release workflow 44938832160 success; CI/Security Audit success.
- Downloaded `pingwaf-linux-amd64.tar.gz` v0.32.41 + sha256; checksum OK.
  The archive now contains `pingwaf.service` with
  `WorkingDirectory=/var/lib/pingwaf` and `pingwaf.toml` with loopback
  `admin_addr`/`grpc_addr`.
- Reinstalled following the fixed Path 3: idempotent user, unit from
  `pingwaf-linux-amd64/`, config + generated `PINGWAF_SECRET_KEY`,
  `PINGWAF_DB_URL=.../pingwaf_v3241`, `PINGWAF_ADMIN_PASSWORD`, JWT,
  registration off, allocator env. Started with systemd.
- Result: no cache/allocator warnings; DB logged as `pingwaf_v3241`; health
  200; version 0.32.41; login with seeded password 200 (must_change true);
  first site create 403; password change 204; login with new password 200;
  site `v3241-test.example.test` create 201; HTTP proxy 200; restart 200.
- Final admin password on the test host: `Manual-0.32.41-Final!`.
- Dashboard/gRPC loopback-only (`127.0.0.1:9080/9090`); data plane 80/443.
- Site docs deployed: https://www.pingwaf.com/docs/deployment/ contains the
  manual-tarball/WorkingDirectory notes.
