# Independent review — per-site image optimization (`image_optim`)

- **Repo:** `/Users/shuaizeng/Documents/work/newapi/pingwaf` (PingWAF 0.33.5 workspace)
- **Reviewer:** independent code review subagent
- **Date:** 2026-11-28 23:10–23:25 +08:00
- **Scope:** the uncommitted feature described in the task (`git status` / `git diff`), plus the
  `pingap-imageoptim` plugin and the pingora cache flow it now runs behind.
- **Read-only:** no feature file was modified. This report is the only file written.
  `cargo check` / `cargo test` / `npm run lint|build|test` were run; they only write `target/`
  and `web/dist/` (both gitignored).
- **Moving target:** `pingap-imageoptim/src/lib.rs` was modified by another writer at **23:13**,
  during this review (it added `accepts_mime`, fixing `Accept: …;q=0`). All findings below were
  re-verified against the file as it stands at 23:25. The q-value fix does **not** address
  findings H1/H2/H3.

## Verdict

**Fix-then-ship.** The control-plane plumbing (migration, model, proto, agent cache, translation,
feature gating, release workflow) is sound and compiles/tests clean. The feature is off by
default, so no existing site changes behaviour. However, turning it on exposes three real
correctness/DoS defects in the plugin. The feature's own documentation and console UI also
falsely describe the plugin's `Accept` handling and what the cache stores (H1, M1) and promise a
16 MiB buffering cap (H3). Fix H1–H3 (or at minimum H1) and the false documentation before
shipping; M1–M3 are API/artifact-contract defects that should be fixed in the same change.

Severity counts: **0 blocker / 3 high / 4 medium / 6 low.**

---

## HIGH

### H1. `Accept` present but no configured format matched → lossy re-encode with an invalid `Content-Type`, contradicting every doc the feature ships

**Where:** `pingap-imageoptim/src/lib.rs:255-289` (format fallback + header rewrite),
`pingap-imageoptim/src/lib.rs:92-118` (body handler).

**Trigger:** a site enables optimization with `formats = ["webp","avif"]`; the client sends an
`Accept` header that contains neither `image/webp` nor `image/avif` — e.g. `Accept: */*`
(the default for `fetch()`, curl, Python `requests`, wget), `Accept: image/png`, or
`Accept: image/*`. The origin returns `Content-Type: image/png` (or `image/jpeg`).

**Evidence (current code):**

```rust
// lib.rs:255-259 — no match leaves format_type as the *stripped* type
let mut format_type = image_type.clone();          // "png" / "jpeg"
for item in self.output_mimes.iter() {
    if accepts_mime(accept_str, item) { format_type = item.clone(); break; }
}
...
// lib.rs:266 — Content-Length is always removed
if let Some(value) = upstream_response.remove_header(&http::header::CONTENT_LENGTH) ...
// lib.rs:283-290 — chunked + Content-Type written unconditionally
upstream_response.insert_header(TRANSFER_ENCODING, "chunked");
upstream_response.insert_header(CONTENT_TYPE, &format_type);   // <-- "png", not "image/png"
ctx.add_modify_body_handler(PLUGIN_ID, Box::new(ImageOptimizer { ... }));
```

The body handler then always re-encodes (`format_type == "png"` falls into
`_ => optimize_png`, `"jpeg"` into `optimize_jpeg`), so the client receives a **lossy**
re-encode of an image it did not ask to be changed, with `Content-Type: png` / `Content-Type:
jpeg` (not a valid media type), no `Content-Length`, and chunked framing.

**Impact:** broken/ambiguous responses for any non-browser client (JS `fetch()` blobs get an empty
`blob.type`), and an unnecessary CPU cost per image request. The feature's docs state the
opposite in four places:

- `docs/user-guide.md:557-559` — “a client that accepts neither gets the original bytes”.
- `docs/user-guide.md:567-569` — “the second keeps the origin bytes”.
- `web/src/i18n/locales/{en,zh,ja}/common.json:1219` (`imageOptimSwitchHint`) — “everything else
  passes through untouched”.
- `CHANGELOG.md:20-21` — “only converts when the request's `Accept` header lists the chosen
  format”.
- Even the just-added `accepts_mime` comment (`pingap-imageoptim/src/lib.rs:41-47`) says “`*/*`
  keeps the origin bytes, which is … what the cache key assumes” — the response path does not.

**Required fix:** after the output-mime loop, if nothing matched, return
`ResponsePluginResult::Unchanged` **before** removing `Content-Length` / setting chunked /
registering the body handler. Only extend the cache keys (below) when a conversion will actually
happen. Add a unit test for `Accept: */*` and `Accept: image/png` asserting `Unchanged` and an
untouched header.

### H2. Decode or encode failure empties the response body (broken images; also breaks `Range`/206)

**Where:** `pingap-imageoptim/src/lib.rs:97-118`.

**Trigger:** any image response on an optimized site that the `image` crate cannot decode, or that
fails re-encoding. The most common reachable triggers:

- a **`206 Partial Content`** response (the plugin never checks the status): the partial JPEG/PNG
  bytes are buffered and `load_image` fails (or decodes a partial image while `Content-Range` is
  left in place — broken either way);
- a truncated / mislabelled image (e.g. WebP bytes served as `image/png`, an SVG mislabelled).

**Evidence:**

```rust
// lib.rs:97-113
if let Some(data) = body {
    self.buffer.extend(&data[..]);
    data.clear();                       // <-- original bytes dropped before we know they decode
}
if !end_of_stream { return Ok(()); }
if let Ok(info) = load_image(&self.buffer, &self.image_type) {
    let result = match self.format_type.as_str() { ... };
    if let Ok(data) = result { *body = Some(Bytes::from(data)); }   // only set on success
}
Ok(())
```

If `load_image` or the encoder returns `Err`, `body` stays `Some(Bytes::new())` and
`handle_upstream_response_body` reports `FullyReplaced` (`lib.rs:306-320`). The client gets
`200`/`206`, chunked, with a **zero-length body**. `Content-Range`/`Accept-Ranges` are not removed,
so a 206 is protocol-inconsistent as well.

**Impact:** an image disappears (empty body) instead of being passed through. The plugin already
has a “pass through untouched” path for oversized bodies; decode failure needs the same fallback.

**Required fix:** do not clear `body` until the decode succeeds (keep the original bytes in the
buffer and write them back on failure), or record the original chunks and restore them. Skip
non-200 responses (`status != 200`) before doing any of this. Add tests for a truncated PNG and
for a 206.

### H3. No buffering cap when `Content-Length` is absent, and no decoded-dimension limit → edge memory DoS; docs claim a 16 MiB cap

**Where:** `pingap-imageoptim/src/lib.rs:99` (unbounded `extend`), `:266-281` (cap read only from
`Content-Length`), `:105` (`image::load` with no `Limits`).

**Trigger:** an origin (or a user-upload path) returns an image response **without**
`Content-Length` — i.e. chunked, which is normal for dynamic/user-content images — of any size, or
returns a small PNG/JPEG whose decoded dimensions are huge (decompression bomb). The optimizer
buffers every chunk (`self.buffer.extend`) and then decodes to RGBA (`~4 × width × height` bytes).

**Evidence:** the `MAX_IMAGE_BYTES` check exists only inside the `if let Some(value) =
remove_header(CONTENT_LENGTH)` block (`:266-281`). A chunked response never enters it, so
`capacity` stays `8192` and the buffer grows without limit. `load_image` (`optimizer.rs`) calls
`image::load` without `Limits`.

**Impact:** OOM / RSS blow-up on the edge from a single request; on a WAF this is a denial-of-service
surface on any site that enables the feature for user-uploaded images.

**Required fix:** enforce a running cap in `ImageOptimizer::handle` (`if self.buffer.len() + data.len()
> MAX_IMAGE_BYTES { pass through / drop handler }`), and decode with `image::Limits`
(max width/height/alloc). `docs/user-guide.md:574-575` (“images larger than 16 MiB are passed
through rather than buffered”) must be corrected to state the real condition.

---

## MEDIUM

### M1. The cache stores the **optimized** bytes, not the originals — and the UI/code comment say the opposite; the no-`Accept` and no-match variants share a cache key

**Where:** `src/pingwaf.rs:1455-1457` (comment), `web/src/i18n/locales/{en,zh,ja}/common.json:1226`
(`imageOptimNote`), `pingap-imageoptim/src/lib.rs:198-222` (cache-key extension).

**Evidence that the cache stores the optimized body:** the optimizer runs at the **upstream**
stage (`handle_upstream_response` / `handle_upstream_response_body`), and pingora writes the cache
*after* the upstream filters:

- `pingora-proxy-0.9.1/src/proxy_h1.rs:869` calls `self.upstream_filter(...)` (which invokes
  `upstream_response_filter` → the plugin mutates the header, and `upstream_response_body_filter`
  → the plugin replaces the body);
- `pingora-proxy-0.9.1/src/proxy_h1.rs:879-883` then calls `cache_http_task(session, &task, …)`
  with that same, already-mutated task.
- The repo's own `docs/http-lifecycle.md:202-206` states the rule: “changes made by
  `upstream_response_filter` / `upstream_response_body_filter` are part of the stored copy.”
- The plugin's own design confirms it: `handle_request` extends the cache key with the accepted
  output mimes (`lib.rs:211-221`) precisely because different variants are stored.

So `docs/user-guide.md:565-573` is accurate (“the first is stored optimized … what is stored is
the response the client received”), while the code comment and all three UI notes are false:
“the cache keeps the original bytes” / “缓存里保存的仍是原始字节” / “キャッシュには元のバイト列が残ります”.

**Secondary defect in the same mechanism:** the cache key suffix is added only when
`accept_images` is non-empty. A request with **no** `Accept` header and a request whose `Accept`
matches none of the formats both use the *unsuffixed* key, but they produce **different**
responses (origin bytes vs. the lossy re-encode from H1). Whichever request fills the entry first
is served to the other. Fixing H1 (return `Unchanged` on no match) removes this contamination;
the comment/UI text still needs correcting.

**Required fix:** correct `src/pingwaf.rs:1455-1457` and the three `imageOptimNote` strings to say
the cache stores the negotiated variant; fix H1 to remove the cross-variant write.

### M2. `Vary: Accept` is never emitted → a downstream shared cache can serve WebP/AVIF to a client that does not accept it

**Where:** `pingap-imageoptim/src/lib.rs:283-289` — only `Transfer-Encoding` and `Content-Type`
are rewritten; no `Vary` header is added anywhere in the crate.

**Trigger:** any shared cache/CDN in front of PingWAF (the product explicitly supports this via
`trust_proxy_headers`). The WAF's own cache key is variant-aware, but a CDN keyed on the URL alone
will store the WebP body and replay it to clients that do not send `image/webp`.

**Required fix:** add/merge `Vary: Accept` when a conversion happens (and when it is skipped, if
the origin's own `Vary` must be preserved).

### M3. `make release-agent` does not enable `imageoptim`, unlike the released agent

**Where:** `Makefile:173-174` — `cargo build --release --bin pingwaf-agent --features=tracing,edge`.
The release workflow is correct: `.github/workflows/release.yml:200` / `:207` set
`features: "--features tracing,imageoptim"`, and the agent step appends `,edge`
(`release.yml:300`), so both shipped binaries register the plugin.

**Impact:** the local artifact documented as “the artifact `install.sh --mode agent` downloads”
builds a binary **without** the optimizer; on a site with a policy it takes the
`#[cfg(not(feature = "imageoptim"))]` fallback in `src/pingwaf.rs:964-976` and logs the “built
without the `imageoptim` feature” warning. A developer verifying the feature against
`make release-agent` sees the wrong binary.

**Required fix:** add `imageoptim` to the Makefile target (keep it in lockstep with
`release.yml`), or make the target call the same feature list.

### M4. The documented tri-state (`absent` = unchanged, `null` = clear) does not work: `null` is treated as absent

**Where:** `pingwaf-server/src/api/cache.rs:501` (`image_optimization: Option<Option<ImageOptimization>>`
with `#[serde(default)]`), comment at `:498-499`; `web/src/api/types.ts:2158`; the contract test
`web/src/api/imageOptimizationContract.test.ts` asserts `{ image_optimization: null }` means
“stop optimizing”.

**Evidence:** `Option<Option<T>>` does not distinguish JSON `null` from a missing key in serde;
both deserialize to `None`. Minimal probe (outside the repo):

```
absent = Ok(P { x: None })
null   = Ok(P { x: None })
value  = Ok(P { x: Some(Some(5)) })
```

So `PUT …/cache-settings {"image_optimization": null}` leaves the stored policy untouched, and
`validated_image_optim` is `None` → `stored = None` would only run for a case serde never
produces. The same pre-existing bug affects `max_file_size_mb`, `type_limits` and
`cache_type_policy`; the new field inherits it and the new code comment/types/tests claim the
opposite.

**Required fix:** a custom `deserialize_with` (e.g. `Option::<T>::deserialize` wrapped so an
explicit `null` becomes `Some(None)`) or a `Nullable<T>` wrapper, applied to this field (and the
three siblings in the same struct), plus a handler-level test that a `null` clears the column.

---

## LOW

### L1. Docs/comment claims that are wrong (beyond H1/H3/M1)

- `docs/user-guide.md:558-559`, `:568-569`, `:574-575` — “original bytes”, “keeps the origin
  bytes”, “16 MiB passed through”.
- `CHANGELOG.md:20-21` — “only converts when the request's `Accept` header lists the chosen
  format, and passes oversized images through”.
- `pingap-imageoptim/src/lib.rs:41-47` — the new `accepts_mime` doc comment claims `*/*` keeps
  the origin bytes; the response path does not.
- `docs/api.md:3028-3031` — documents `null` resets for `cache_type_policy` (pre-existing, see M4);
  the new `image_optimization` row (`:3040`) documents validation but not the (broken) clear
  semantics.

### L2. The site docs tree was not updated

`site/src/content/docs/**` (the site's own documentation, which the project rules say must track
behaviour changes) has no image-optimization page/section; the diff only adds a marketing bullet
to `site/src/content/{en,es,fr,ja,zh}/features.ts`. `docs/user-guide.md` and `docs/api.md` are the
only doc surfaces touched.

### L3. Test gaps on the most failure-prone links

- No test that `site_cache_settings_to_proto` carries `image_optimization` into the bundle
  (`pingwaf-server/src/grpc/config.rs:600-654`) — the control-plane → agent link is only covered
  indirectly.
- No test for the no-match `Accept` path (H1) or a decode failure (H2) in `pingap-imageoptim`.
- No handler test for the `null` clear semantics (M4).
- `web/src/api/imageOptimizationContract.test.ts` is a string `toContain` grep over
  `CachingPage.tsx`; it passes even if the rendered behaviour changes. It does pass
  (`3 passed`), and `npm run lint` (0 errors) / `npm run build` succeed.

### L4. UI nits

- Re-enabling a format appends it to `formats`, changing the site's preference order (the plugin
  walks `output_types` in order) and making `imageOptimDirty` true for a reorder the operator may
  not intend (`CachingPage.tsx:1427-1436`).
- Clearing a quality input yields `Number('') === 0`, which renders “0” and only fails at save
  (`CachingPage.tsx:1443-1500`).
- For a never-configured site the switch is off but the WebP/AVIF toggles render **checked**
  (defaults) and disabled — visually contradictory (`CachingPage.tsx:1421-1425`).
- The console has no way to return to the `null` (“never configured”) state; it can only save
  `enabled: false` (`CachingPage.tsx:492-496`). That is defensible, but it means the documented
  tri-state is API-only.

### L5. `304` / `HEAD` responses are mutated

`handle_upstream_response` never checks the status or method. A `304` that carries
`Content-Type: image/png` (some origins/CDNs do) gets `Content-Type: image/webp` and
`Transfer-Encoding: chunked` even though it has no body; a `HEAD` loses `Content-Length`. A
browser that already has the PNG cached can then treat it as WebP. Low likelihood, cheap fix:
skip `status != 200` (and `HEAD`).

### L6. Fallback warning is per config build, not per site

`src/pingwaf.rs:964-976` warns on every config build/reload for each site with an enabled policy
on a non-`imageoptim` build. The docs say “logs one warning per site”
(`docs/user-guide.md:576-578`). Cosmetic.

---

## What is correct

- **Migration** (`pingwaf-server/src/migration/m20240101_000111_site_image_optimization.rs`):
  additive nullable `JSONB` column, reversible `DROP COLUMN IF EXISTS`, registered in
  `migration/mod.rs` with the count test updated to 111. Matches the model field
  (`models/sites.rs:74`) and the `cache_type_policy` precedent (migration 51).
- **Proto** (`pingwaf-proto/proto/control_plane.proto:614-625`, `:628-638`): a new
  `ImageOptimization` message and `optional … = 4` on `SiteCacheSettings`; wire-compatible in both
  directions (old agents ignore field 4; new agents default to `None`).
- **Control-plane bundle** (`pingwaf-server/src/grpc/config.rs:615-654`): the policy is
  deserialized from the stored JSON, mapped field-by-field, and included in the “does this site
  override anything?” check — so a site whose *only* cache-adjacent setting is image optimization
  still gets a `SiteCacheSettings` message. A malformed stored row degrades to `None`, not an
  error.
- **Agent** (`pingwaf-agent/src/cache/mod.rs:872-900`, `:3327-3356`): the mirror struct has
  `#[serde(default)]`, so old `sites.json` files load and new fields are ignored by old agents
  (no `deny_unknown_fields`); the conversion copies every field. The bundle fingerprint
  (`grpc/config.rs:1921`) covers the new field, so a policy change triggers the agent reload and
  `src/pingwaf.rs` rebuilds the plugin conf.
- **Data-plane translation** (`src/pingwaf.rs:911-977`, `:1452-1464`): site-scoped plugin name
  (`{site_id}_image_optim`), conf keys exactly matching `ImageOptim::try_from`
  (`output_types`/`png_quality`/`jpeg_quality`/`avif_quality`/`avif_speed`), plugin appended after
  the cache plugin, `None` when disabled/empty-formats, and the new test asserts presence,
  values and cache→optimizer ordering (`src/pingwaf.rs:4795-4891`, passes).
- **Feature gating**: the `#[cfg]` split in `src/pingwaf.rs` is correct (no plugin conf is emitted
  without the feature; a warning is logged). `src/edge_main.rs:46-51` links the crate — verified
  on a `--features full,edge` build: `strings target/debug/pingwaf-agent | grep -c _image_optimize_`
  → `1` (the string only exists in `pingap-imageoptim`), and `nm` lists the crate's CGU objects.
  The registration mechanism itself works at runtime: a `full` build validates a config containing
  `category = "image_optim"` (`pingwaf -c /tmp/pw-imageopt-test.toml -t` → “Validate config
  success”). `release.yml` compiles the feature into **both** binaries (main `--features
  tracing,imageoptim`; agent `--features tracing,imageoptim,edge`).
- **API** (`pingwaf-server/src/api/cache.rs`): `validate_image_optimization` lowercases/dedups
  formats, rejects unsupported formats with `400`, requires ≥1 format when enabled, and bounds
  qualities 1–100 / speed 1–10 — matching the plugin's own clamps. Authz is unchanged
  (`load_site_write` for PUT, `load_site_read` for GET). An invalid stored JSON row cannot crash
  the GET: `settings_view` uses `.and_then(|v| serde_json::from_value(v).ok())`.
- **Defaults consistency**: server `ImageOptimization::default()` = `enabled:false`,
  `webp,avif`, 90/80/75/3; the console's `DEFAULT_IMAGE_OPTIMIZATION` matches, and the server test
  pins it.
- **UI mechanics**: the dirty check works for the normal flow (null and `enabled:false` both render
  as off, which matches the server semantics); the form pre-checks enabled-without-format and the
  quality/speed ranges; `npm run lint` → 0 errors, `npm run build` → success,
  `npx vitest run src/api/imageOptimizationContract.test.ts` → 3 passed.
- **Existing sites are unaffected**: the migration writes `NULL`, the default policy is
  `enabled: false`, and `site_image_optim_plugin` filters on `enabled`.
- **Config history/restore** is column-generic (`config_catalog` table specs, `config_restore`
  reads `information_schema` and merges over the live row), so the new nullable column is captured
  and restored without changes.

## Commands run (evidence)

```text
cargo check --features full --all-targets                      -> exit 0
cargo test -p pingwaf-server --lib image_optim                 -> 2 passed
cargo test -p pingap-plugin --lib cache::tests                 -> 19 passed
cargo test --features full --bin pingwaf image_optimization_…  -> 1 passed
cargo build --bin pingwaf-agent --features full,edge           -> exit 0
strings target/debug/pingwaf-agent | grep -c _image_optimize_  -> 1
pingwaf -c /tmp/pw-imageopt-test.toml -t                       -> Validate config success
cd web && npm run lint                                         -> 0 errors (15 pre-existing warnings)
cd web && npm run build                                        -> built
cd web && npx vitest run src/api/imageOptimizationContract…    -> 3 passed
```

Not verified end-to-end (read-only, no DB/agent deployment): an actual HTTP response through the
optimizer, and the agent process registering the plugin at runtime. H1/H2/H3 are established from
the code path; the 206 trigger's exact decoder outcome depends on the `image` crate, but both
possible outcomes (empty body, or re-encoded body under a stale `Content-Range`) are broken.
---

## Disposition (fixes applied after the review)

| Finding | Status | Change |
| --- | --- | --- |
| H1 no-format match rewrote the type and re-encoded lossily | **Fixed** | `handle_upstream_response` now returns `Unchanged` when no configured format is explicitly accepted; the content type is never set to the bare `png`/`jpeg` type. Tests: `test_accept_without_a_supported_format_is_passed_through` (`*/*`, `image/png`, `image/*`, `webp;q=0`). |
| H2 decode/encode failure emptied the body | **Fixed** | On failure the buffered origin bytes are emitted instead of `None`; test `test_a_failed_reencode_keeps_the_original_bytes`. |
| H3 unbounded buffering without `Content-Length`; no decode limits | **Fixed** | Optimization requires a declared `Content-Length` ≤ 16 MiB (chunked images pass through); the body buffer is capped and falls back to pass-through if a lying origin exceeds it; `load_image` applies `image::Limits` (20 000 px per side, 320 MiB alloc). |
| M4 docs/comments claimed the cache keeps the original bytes | **Fixed** | `docs/user-guide.md`, the `src/pingwaf.rs` comment and the console note now state that the cache stores the variant the client received, keyed per accepted format. |
| M5 no `Vary: Accept` | **Fixed** | The plugin appends `Vary: Accept` when it converts, so a fronting CDN caches the variants apart. |
| M6 `make release-agent` lacked `imageoptim` | **Fixed** | Target now builds `tracing,imageoptim,edge`, matching `release.yml`. |
| M7 `Option<Option<T>>` treated explicit `null` as absent | **Fixed** | `deserialize_explicit_null` on all four tri-state update fields (also fixes the pre-existing `max_file_size_mb` / `type_limits` / `cache_type_policy` bug); test `the_update_request_distinguishes_absent_from_null`. |
| L8 docs/code mismatch, site docs untouched | **Fixed (site docs N/A)** | User guide and CHANGELOG now describe the real behaviour; the site's features page carries the capability bullet (the site has no caching page to extend). |
| L9 test gaps | **Mostly fixed** | Added: no-match / decode-failure / no-Content-Length / 304 plugin tests, the tri-state deserializer test, and `image_optimization_to_proto` (unset / unparsable / configured). The web contract test remains a source-level assertion. |
| L10 304/HEAD rewritten | **Fixed** | The header handler skips anything that is not a `200` and skips `HEAD`. |
