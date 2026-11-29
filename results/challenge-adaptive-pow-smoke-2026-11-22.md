# Challenge adaptive PoW + per-IP limits — verification (2026-11-22)

Feature: adaptive proof-of-work difficulty (`base_difficulty` / `max_difficulty`)
and per host+IP issuance / verification limits (`issue_limit_per_min` /
`verify_limit_per_min`) for the challenge subsystem, wired from the control
plane (`challenge_settings` migration 000103 → proto `ChallengeConfig` → agent
cache → challenge plugin) and exposed in the console.

## Verification matrix

| Gate | Command | Result |
| --- | --- | --- |
| Affected crates (clean target dir) | `CARGO_HOME=/tmp/cargo-home CARGO_TARGET_DIR=/tmp/pw-target cargo test -p pingwaf-challenge -p pingap-plugin -p pingwaf-server -p pingwaf-agent` | exit 0 — challenge 65, plugin 334, server 685, agent 112, agent doctest 1, 0 failed |
| Workspace suite | `cargo test --workspace --features full` | exit 0 |
| Lint | `typos`; `cargo clippy --features=full --all-targets --all -- --deny=warnings`; `cargo clippy --bin pingwaf-agent --features=full,edge -- --deny=warnings` | all exit 0, no warnings |
| Format | `cargo fmt --all -- --check` | clean |
| API docs | `python3 ./scripts/check-api-docs.py` | 257 routes match `docs/api.md` |
| Docs prompts | `./scripts/check-docs-prompts.sh` | 0 errors |
| Web | `npm run lint` / `npm test` / `npm run build` in `web/` | 0 errors, 373 tests, build OK |
| Site | `npm run verify` in `site/` | content contract OK, build 56 pages, links OK |

`/tmp/cargo-home` + `CARGO_TARGET_DIR=/tmp/pw-target` is a sandbox artifact of
this machine (`~/.cargo` is not writable here and the shared `target/` is being
rewritten by concurrent builds); the isolated run is the authoritative one.

## Unit/behaviour coverage added

- `pingwaf-challenge::limits` — fixed-window limiter: per-key budgets, window
  rollover, zero = unlimited, TTL pruning, saturation reporting.
- `pingwaf-challenge::difficulty` — adaptive difficulty: base for a quiet
  client, failures raise to the ceiling, request pressure adds capped steps,
  time decay, success reset, clamping.
- `pingwaf-challenge::js_challenge` — `pending_verification_uses_the_issued_difficulty`:
  a challenge issued at 0 bits verifies although the engine is configured for
  20, a submission below the issued difficulty fails without spending the
  nonce, and the same nonce still verifies afterwards.
- `pingap-plugin::challenge` — issuance over the limit → `429` with
  `x-pingwaf-mitigated: block`; verification over the limit → `429` while the
  pending entry survives; adaptive difficulty raises the page's stated
  difficulty to the site ceiling, the page's own solution verifies, and a
  success resets the pressure.
- `pingwaf-server::api::challenge` — difficulty bounds 4–28, `max >= base`,
  per-minute limits 1–1000000.

## Browser smoke check

Local standalone edge (`target/debug/pingwaf -c /tmp/pw-smoke/pingwaf.toml`), a
Node origin on `127.0.0.1:18091`, and a real (headed) Chrome driven by
Playwright (`results/challenge-adaptive-pow-smoke.mjs`). No control plane, no
database: the challenge plugin runs on its standalone configuration, which is
the same code path the per-site settings feed.

```toml
[plugins.challenge]
category = "challenge"
under_attack_mode = true
pow_difficulty = 12            # base, lowered so the run is quick
pow_max_difficulty = 12        # pinned: no adaptive headroom in this run
pow_issue_limit_per_min = 120  # shipped default
pow_verify_limit_per_min = 300 # shipped default
cookie_secret = "challenge-smoke-secret"
```

The page refuses clients it can identify as automated (`navigator.webdriver`,
`HeadlessChrome` in the User-Agent), so the browser is launched the way a
visitor's is: headed, without `--enable-automation`, with
`--disable-blink-features=AutomationControlled`.

```
PASS challenge page is 503 — status=503
PASS challenge page carries x-pingwaf-mitigated: challenge — challenge
PASS page states the configured difficulty — difficulty=12
PASS browser solved the challenge and reached the origin
PASS verify endpoint answered 200 — status=200
PASS clearance cookie was stored
PASS clearance cookie is HttpOnly
PASS a cleared visitor is not challenged again — status=200
PASS the cleared visitor reaches the origin
SMOKE PASS
```

## Over-limit responses (curl)

Issuance, with `pow_issue_limit_per_min = 1`:

```
$ curl -i http://127.0.0.1:18080/            # 1st
HTTP/1.1 503 Service Unavailable
Server: pingwaf
x-pingwaf-mitigated: challenge

$ curl -i http://127.0.0.1:18080/            # 2nd
HTTP/1.1 429 Too Many Requests
Content-Type: text/html; charset=utf-8
Server: pingwaf
x-pingwaf-mitigated: block
retry-after: 60
<body>Rate Limit Exceeded</body>
```

Verification of one real pending challenge, with `pow_verify_limit_per_min = 2`
(each request a deliberately invalid submission — bad fingerprint — so it is
rejected by the verifier and counted):

```
attempt 1: 403        # verifier rejection, counted
attempt 2: 403        # verifier rejection, counted
attempt 3: 429 Too Many Requests
          x-pingwaf-mitigated: block
          retry-after: 60
          <body>Rate Limit Exceeded</body>
```

The over-limit attempt is rejected before the nonce is spent;
`test_verify_over_the_limit_does_not_consume_the_nonce` asserts the pending
entry survives the `429`.
## Review repair (t7)

Three findings from the t5 review were fixed; the checks below re-run the
behaviour they cover.

### R1 — a saturated issuance table must not lock visitors out

`LimitDecision::Saturated` now mints the page (without a budget entry); only
`Deny` answers `429`. Verified two ways:

* unit test `test_saturated_issuance_table_still_issues_a_challenge` fills the
  shared table to its 8192-key ceiling, asserts the next key is `Saturated`,
  then asserts a new visitor still gets a `503` page whose stated difficulty is
  the one recorded for verification;
* live edge, 8300 distinct client addresses (one page each, so the table is
  full), then a visitor the table has never seen:

```
filled=8300 challenges=8300 rateLimited=0
new visitor after saturation: 503
```

Verification still fails closed on saturation (a full table must not become an
unmetered guessing channel), and the pending challenge is left intact.

### R2 — WAF-minted pages share one guarded mint

`deny_request` (IP/geo/access rules, bot protection), `enforce_verdict` (WAF
rule `Challenge` verdicts) and the rate-limit challenge path now call
`mint_challenge` — the same helper the CC gate uses. The site's
`base_difficulty`/`max_difficulty`, the shared per-host+IP issuance budget and
the shared failure pressure apply to every mint, and the difficulty recorded for
verification is the one the page states.

Unit test `waf_challenge_verdicts_share_the_site_difficulty_and_budget`: with a
site configured at base 6 / issue limit 1 and a fallback of 20, the first
`deny_request` challenge is a `503` stating `difficulty: 6`, its pending entry
records 6, and the second mint for the same client is a `429` (stamped
`block`) with no pending entry.

### R4 — the verify 429 reaches the access log

`handle_verify` now stamps the submission's request id on the request context
and emits the generated access entry for the `429`. Unit test
`verify_rate_limit_is_written_to_the_access_log` asserts the queued entry has
`response_status = 429`, the page's `request_id`, the client address and the
site id, and that the allowed-but-rejected attempt before it produced no entry.

### Re-verified live behaviour (final binary)

```
issuance (limit 1/min):  503 -> 429  x-pingwaf-mitigated: block, retry-after: 60
verify (limit 2/min):    403, 403, 429  x-pingwaf-mitigated: block
mismatched UA:           403 "challenge was issued to a different User-Agent"
browser smoke:           9/9 PASS (challenge -> PoW -> 200 -> clearance -> origin)
```
