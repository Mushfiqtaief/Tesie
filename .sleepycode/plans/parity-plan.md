# Tesie ← opencode2api parity plan

Source audits: `/tmp/opencode/research-oc2api/` (maurerr = jasonxu upstream + 3 features;
ebouther = wrapper + external warp-cli pool; 5aranx = thin plugin).

Already at parity (do not redo): Bun uTLS + fetch head order in `mihomo/hub/route/tesroute.go`,
canonical descending `ses_` + boot nonce + 30d window + clock calibration
(`backend/crates/providers/src/opencode/session.rs`), abuse-403 classification,
official prompt/toolset injection + title synthesis, pre-commit SSE gate,
stale-reasoning + effort replays, /24-interleaved candidates, quota probe revival.

## Steps

1. **Egress-keyed WARP cooling + dedupe + retire/replace** — `unlimited.rs`:
   in-memory egress registry keyed by masked /64 (v6) / /32 (v4 == ip_key);
   `sync_warp_pool` skips candidates whose key is cooling/reserved and never
   re-registers a cooling node under a new name; quota path retires the WARP
   node (disable + cool key) and triggers background replacement
   (`request_background_reload` already exists in controller).
2. **Retry-After wiring** — `executor.rs`: `parse_reset_ms` (currently dead) feeds
   `record_rate_limit` cooldown = max(probe_interval, retry_after) capped;
   also in probe path. Needs relay to expose response headers — check
   `x-tesie-*` contract in mihomo fork; if unavailable, parse from error body only.
3. **Per-request random project** for unnamed requests — `executor.rs`
   `build_free_headers_with_lineage`: fall back to `random_project_id()` per
   request instead of stable installation project (keep installation project
   only when downstream sent a valid one / session rotation registry).
4. **Registrar pacing** — `unlimited.rs`: global `blockedTill` from CF 429
   `Retry-After` (default 12s, clamp 5m); registration attempts fail fast while
   blocked; passes schedule from the pause.
5. **#pool semantics** — store proxy URL flag: `pool+`/ `#pool` suffix proxies
   are never cooled/quarantined and candidate selection cycles them; mihomo
   side: fresh connection per relayed request for flagged proxies if feasible
   in `tesroute.go` (check transport cache key).
6. **Tool-shape parity** — `fingerprint.rs`: `fn_<sha256[:12]>` wire names
   (collision suffix), NBSP in client tool descriptions, no-op overlay for
   undeclared official tools, drop orphan tool_use/tool_result pairs.
7. **Larger features** — stream continuation (post-commit resume for Chat),
   anonymous lane circuit breaker (half-open single probe), passive model
   availability. Only if steps 1–6 land cleanly and time remains.
8. **Verification** — `cargo test --workspace`, `tsc --noEmit`, `vite build`,
   isolated-instance live smoke via `TESIE_DATA_DIR=/tmp/opencode/...`.
9. **Commit + push** — one commit per step (or batched), no tag, no `latest`.

Constraints: internal Tesie constants only (no upstream numbers tuned per
their measurements beyond generic shapes). No `latest` moves. No force-push.
