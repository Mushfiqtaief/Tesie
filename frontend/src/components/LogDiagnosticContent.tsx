import { useState } from "react";
import { Check, Copy, FileJson, Globe, Hash, Repeat, ShieldAlert } from "lucide-react";
import type { AttemptLeg, UsageLogRecord } from "../types";
import {
  formatCompactNumber,
  formatCooldownReason,
  formatMs,
  formatNumber,
  formatTps,
  providerDisplayName,
  statusColorStyle,
} from "../utils/format";
import { Button, StatusPill } from "./UiPrimitives";

const ATTEMPT_LEGS_CACHE = new Map<string, AttemptLeg[]>();
const MAX_LEGS_CACHE_SIZE = 500;

export function parseAttemptLegs(rawTrace?: string | null): AttemptLeg[] {
  if (!rawTrace) return [];
  const cached = ATTEMPT_LEGS_CACHE.get(rawTrace);
  if (cached !== undefined) return cached;
  let parsedLegs: AttemptLeg[] = [];
  try {
    const parsed = JSON.parse(rawTrace);
    parsedLegs = Array.isArray(parsed) ? (parsed as AttemptLeg[]) : [];
  } catch {
    parsedLegs = [];
  }
  if (ATTEMPT_LEGS_CACHE.size >= MAX_LEGS_CACHE_SIZE) {
    ATTEMPT_LEGS_CACHE.clear();
  }
  ATTEMPT_LEGS_CACHE.set(rawTrace, parsedLegs);
  return parsedLegs;
}

export function sessionLabelForProvider(providerId: string): string {
  const lower = (providerId || "").toLowerCase();
  if (lower === "antigravity" || lower === "ag") return "Antigravity Session";
  if (lower === "opencode" || lower === "oc") return "OpenCode Session";
  return "Upstream Session";
}

export function extractLegMeta(legs: AttemptLeg[]) {
  const winningLeg = [...legs].reverse().find((l) => l.status >= 200 && l.status < 300);
  const primaryLeg = winningLeg ?? legs[legs.length - 1];
  const anyAccountLeg = primaryLeg?.account_email
    ? primaryLeg
    : [...legs].reverse().find((l) => !!l.account_email || !!l.account_name);
  return {
    accountEmail: anyAccountLeg?.account_email || anyAccountLeg?.account_name || null,
    wireModel: primaryLeg?.wire_model || null,
    reasoningLevel: primaryLeg?.reasoning_level || null,
  };
}

export function buildDiagnosticReport(log: UsageLogRecord) {
  const legs = parseAttemptLegs(log.attempt_trace);
  const meta = extractLegMeta(legs);
  const grossInputTokens = log.prompt_tokens + log.cached_tokens;
  return {
    id: log.id,
    timestamp_iso: new Date(log.created_at).toISOString(),
    request_id: log.request_id,
    session_label: sessionLabelForProvider(log.provider_id),
    session_id: log.session_id ?? null,
    provider_id: log.provider_id,
    model: log.model,
    wire_model: meta.wireModel,
    reasoning_level: meta.reasoningLevel,
    account: meta.accountEmail,
    wire_format: log.wire_format ?? null,
    upstream_url: log.upstream_url ?? null,
    status_code: log.status_code,
    proxy_name: log.proxy_name,
    egress_ip: log.egress_ip,
    attempt_count: log.attempt_count ?? 1,
    attempt_legs: legs,
    metrics: {
      latency_ms: log.latency_ms,
      ttft_ms: log.ttft_ms,
      tokens_per_sec: log.tokens_per_sec,
      uncached_input_tokens: log.prompt_tokens,
      cached_input_tokens: log.cached_tokens,
      gross_input_tokens: grossInputTokens,
      completion_tokens: log.completion_tokens,
      total_tokens: log.total_tokens,
    },
    error_kind: log.error_kind,
    error_summary: formatCooldownReason(log.error_detail) || null,
    error_detail: log.error_detail,
  };
}

export function buildSingleLineSummary(log: UsageLogRecord): string {
  const ts = new Date(log.created_at).toISOString();
  const attempts = log.attempt_count ?? 1;
  const legs = parseAttemptLegs(log.attempt_trace);
  const meta = extractLegMeta(legs);
  const acct = meta.accountEmail ? ` | acct=${meta.accountEmail}` : "";
  const level = meta.reasoningLevel ? ` [${meta.reasoningLevel}]` : "";
  const route = `${log.proxy_name}${log.egress_ip ? ` (${log.egress_ip})` : ""}`;
  const perf =
    log.status_code >= 200 && log.status_code < 300
      ? `${log.prompt_tokens}in/${log.cached_tokens}cache/${log.completion_tokens}out | ${formatTps(log.tokens_per_sec)} | ${formatMs(log.latency_ms)}`
      : `${log.error_kind || "error"}: ${(log.error_detail || "").replace(/\s+/g, " ").slice(0, 180)} | ${formatMs(log.latency_ms)}`;
  return `[${ts}] HTTP ${log.status_code} | ${log.model}${level}${log.wire_format ? ` (${log.wire_format})` : ""}${acct} | ${route} | attempts=${attempts}${log.session_id ? ` | session=${log.session_id}` : ""} | ${perf}`;
}

export function LogDiagnosticContent({
  log,
  onNotify,
}: {
  log: UsageLogRecord;
  onNotify?: (msg: string, isErr?: boolean) => void;
}) {
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  function copyWithFeedback(key: string, text: string, toastMsg?: string) {
    void navigator.clipboard.writeText(text);
    setCopiedKey(key);
    if (toastMsg && onNotify) {
      onNotify(toastMsg);
    }
    setTimeout(() => {
      setCopiedKey((cur) => (cur === key ? null : cur));
    }, 1600);
  }

  const st = statusColorStyle(log.status_code);
  const legs = parseAttemptLegs(log.attempt_trace);
  const meta = extractLegMeta(legs);
  const reportJson = JSON.stringify(buildDiagnosticReport(log), null, 2);
  const summaryLine = buildSingleLineSummary(log);

  const grossContextTokens = log.prompt_tokens + log.cached_tokens;
  const allTokens = grossContextTokens + log.completion_tokens;
  const cacheHitPct =
    grossContextTokens > 0 ? Math.round((log.cached_tokens / grossContextTokens) * 100) : 0;

  const uncachedPct = allTokens > 0 ? (log.prompt_tokens / allTokens) * 100 : 0;
  const cachedPct = allTokens > 0 ? (log.cached_tokens / allTokens) * 100 : 0;
  const outputPct = allTokens > 0 ? (log.completion_tokens / allTokens) * 100 : 0;

  const totalLatency = Math.max(0, log.latency_ms || 0);
  const ttftMs = Math.max(0, Math.min(totalLatency, log.ttft_ms || 0));
  const streamMs = Math.max(0, totalLatency - ttftMs);
  const ttftPct = totalLatency > 0 ? Math.round((ttftMs / totalLatency) * 100) : 0;
  const streamPct = totalLatency > 0 ? Math.max(0, 100 - ttftPct) : 0;

  return (
    <div className="space-y-3 text-xs">
      {/* Status & Quick Copy Actions */}
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl bg-[var(--bg-elevated)]/65 p-3">
        <div className="flex flex-wrap items-center gap-1.5">
          <span
            className="inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 font-mono text-[11px] font-semibold tabular-nums"
            style={{
              backgroundColor: st.bg,
              color: st.fg,
            }}
          >
            HTTP {log.status_code}
          </span>
          {log.wire_format && <StatusPill tone="neutral">{log.wire_format}</StatusPill>}
          {meta.reasoningLevel && (
            <StatusPill tone="accent">level: {meta.reasoningLevel}</StatusPill>
          )}
          {(log.attempt_count ?? 1) > 1 && (
            <StatusPill tone="warning">{log.attempt_count} attempts</StatusPill>
          )}
          {log.error_kind && (
            <span className="font-mono font-medium text-[var(--danger)]">{log.error_kind}</span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            onClick={() =>
              copyWithFeedback("drawer-summary", summaryLine, "Copied single-line summary")
            }
          >
            {copiedKey === "drawer-summary" ? (
              <Check className="h-3.5 w-3.5 text-[var(--success)]" />
            ) : (
              <Copy className="h-3.5 w-3.5" />
            )}
            Summary
          </Button>
          <Button
            variant="primary"
            size="sm"
            onClick={() =>
              copyWithFeedback("drawer-json", reportJson, "Copied full diagnostic JSON")
            }
          >
            {copiedKey === "drawer-json" ? (
              <Check className="h-3.5 w-3.5 text-[var(--success)]" />
            ) : (
              <FileJson className="h-3.5 w-3.5" />
            )}
            JSON
          </Button>
        </div>
      </div>

      {/* Timing Breakdown (TTFT vs Stream Duration + Speed) */}
      <div className="rounded-xl bg-[var(--bg-elevated)]/65 p-3.5 space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <span className="font-medium text-[var(--text-secondary)]">Timing breakdown</span>
          <span className="font-mono font-semibold text-[var(--speed)] tabular-nums">
            {formatTps(log.tokens_per_sec)}
          </span>
        </div>

        <div
          className="flex h-2 w-full overflow-hidden rounded-full bg-[var(--bg-surface)]"
          aria-hidden="true"
        >
          {totalLatency > 0 && (
            <>
              {ttftPct > 0 && (
                <div
                  className="h-full bg-[var(--accent)]"
                  style={{ width: `${ttftPct}%` }}
                />
              )}
              {streamPct > 0 && (
                <div
                  className="h-full bg-[var(--speed)]"
                  style={{ width: `${streamPct}%` }}
                />
              )}
            </>
          )}
        </div>

        <div className="grid grid-cols-3 gap-2 font-mono tabular-nums">
          <div>
            <div className="text-[11px] text-[var(--text-muted)]">TTFT</div>
            <div className="font-semibold text-[var(--accent)]">
              {log.ttft_ms ? formatMs(log.ttft_ms) : "—"}
            </div>
          </div>
          <div>
            <div className="text-[11px] text-[var(--text-muted)]">Generation</div>
            <div className="font-semibold text-[var(--speed)]">
              {totalLatency > 0 && log.ttft_ms ? formatMs(streamMs) : "—"}
            </div>
          </div>
          <div className="text-right">
            <div className="text-[11px] text-[var(--text-muted)]">Total latency</div>
            <div className="font-semibold text-[var(--text-primary)]">
              {formatMs(log.latency_ms)}
            </div>
          </div>
        </div>
      </div>

      {/* Token Composition */}
      <div className="rounded-xl bg-[var(--bg-elevated)]/65 p-3.5 space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="font-medium text-[var(--text-secondary)]">Token composition</span>
          <span className="font-mono text-[11px] text-[var(--text-muted)] tabular-nums">
            {grossContextTokens > 0 ? `${cacheHitPct}% cache hit` : "No context"}{" "}
            &middot; {formatCompactNumber(grossContextTokens)} gross ctx
          </span>
        </div>

        <div
          className="flex h-2 w-full overflow-hidden rounded-full bg-[var(--bg-surface)]"
          aria-hidden="true"
        >
          {allTokens > 0 && (
            <>
              {uncachedPct > 0 && (
                <div
                  className="h-full bg-[var(--token-in)]"
                  style={{ width: `${uncachedPct}%` }}
                />
              )}
              {cachedPct > 0 && (
                <div
                  className="h-full bg-[var(--token-cache)]"
                  style={{ width: `${cachedPct}%` }}
                />
              )}
              {outputPct > 0 && (
                <div
                  className="h-full bg-[var(--token-out)]"
                  style={{ width: `${outputPct}%` }}
                />
              )}
            </>
          )}
        </div>

        <div className="grid grid-cols-4 gap-2 font-mono tabular-nums">
          <div>
            <div className="text-[11px] text-[var(--text-muted)]">Uncached in</div>
            <div className="font-semibold text-[var(--token-in)]">
              {formatNumber(log.prompt_tokens)}
            </div>
          </div>
          <div>
            <div className="text-[11px] text-[var(--text-muted)]">Cached read</div>
            <div className="font-semibold text-[var(--token-cache)]">
              {formatNumber(log.cached_tokens)}
            </div>
          </div>
          <div>
            <div className="text-[11px] text-[var(--text-muted)]">Output</div>
            <div className="font-semibold text-[var(--token-out)]">
              {formatNumber(log.completion_tokens)}
            </div>
          </div>
          <div className="text-right">
            <div className="text-[11px] text-[var(--text-muted)]" title="Uncached In + Output">
              Net In+Out
            </div>
            <div className="font-semibold text-[var(--text-primary)]">
              {formatNumber(log.total_tokens)}
            </div>
          </div>
        </div>
      </div>

      {/* Model, Route & Identity Key-Value List */}
      <div className="rounded-xl bg-[var(--bg-elevated)]/65 p-3.5 space-y-2.5">
        <div className="flex items-start justify-between gap-3">
          <span className="shrink-0 text-[var(--text-muted)]">Model</span>
          <div className="min-w-0 text-right font-mono">
            <div className="truncate font-semibold text-[var(--text-primary)]" title={log.model}>
              {log.model}
            </div>
            {meta.wireModel && meta.wireModel !== log.model && (
              <div className="truncate text-[11px] text-[var(--text-muted)]">
                wire: {meta.wireModel}
              </div>
            )}
          </div>
        </div>

        <div className="flex items-center justify-between gap-3">
          <span className="shrink-0 text-[var(--text-muted)]">Provider &amp; route</span>
          <div className="min-w-0 truncate text-right">
            <span className="font-medium text-[var(--text-primary)]">
              {providerDisplayName(log.provider_id)}
            </span>
            <span className="mx-1.5 text-[var(--text-muted)]">&middot;</span>
            <span className="font-mono text-[var(--text-secondary)]">{log.proxy_name}</span>
            {log.egress_ip && (
              <>
                <span className="mx-1.5 text-[var(--text-muted)]">&middot;</span>
                <span className="font-mono text-[var(--token-cache)]">{log.egress_ip}</span>
              </>
            )}
          </div>
        </div>

        {meta.accountEmail && (
          <div className="flex items-center justify-between gap-3">
            <span className="shrink-0 text-[var(--text-muted)]">Account</span>
            <span className="min-w-0 truncate font-medium text-[var(--accent)]" title={meta.accountEmail}>
              {meta.accountEmail}
            </span>
          </div>
        )}

        <div className="flex items-center justify-between gap-3">
          <span className="inline-flex shrink-0 items-center gap-1 text-[var(--text-muted)]">
            <Hash className="h-3 w-3" />
            Request ID
          </span>
          <button
            type="button"
            onClick={() => copyWithFeedback("req-id", log.request_id, "Copied request ID")}
            className="inline-flex min-w-0 items-center gap-1 font-mono text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
          >
            <span className="max-w-[230px] truncate">{log.request_id}</span>
            {copiedKey === "req-id" ? (
              <Check className="h-3 w-3 shrink-0 text-[var(--success)]" />
            ) : (
              <Copy className="h-3 w-3 shrink-0" />
            )}
          </button>
        </div>

        {log.session_id && (
          <div className="flex items-center justify-between gap-3">
            <span className="shrink-0 text-[var(--text-muted)]">
              {sessionLabelForProvider(log.provider_id)}
            </span>
            <button
              type="button"
              onClick={() =>
                copyWithFeedback("ses-id", log.session_id || "", "Copied session ID")
              }
              className="inline-flex min-w-0 items-center gap-1 font-mono text-[11px] text-[var(--token-cache)] hover:underline"
            >
              <span className="max-w-[230px] truncate">{log.session_id}</span>
              {copiedKey === "ses-id" ? (
                <Check className="h-3 w-3 shrink-0 text-[var(--success)]" />
              ) : (
                <Copy className="h-3 w-3 shrink-0" />
              )}
            </button>
          </div>
        )}

        {log.upstream_url && (
          <div className="space-y-1">
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1 text-[var(--text-muted)]">
                <Globe className="h-3 w-3" />
                Upstream endpoint
              </span>
              <button
                type="button"
                onClick={() =>
                  copyWithFeedback("up-url", log.upstream_url || "", "Copied upstream URL")
                }
                className="inline-flex items-center gap-1 text-[11px] text-[var(--accent)] hover:underline"
              >
                {copiedKey === "up-url" ? (
                  <Check className="h-3 w-3 text-[var(--success)]" />
                ) : (
                  <Copy className="h-3 w-3" />
                )}
                Copy URL
              </button>
            </div>
            <div className="break-all rounded-lg bg-[var(--bg-surface)]/80 px-2.5 py-1.5 font-mono text-[11px] text-[var(--text-secondary)]">
              {log.upstream_url}
            </div>
          </div>
        )}

        <div className="flex items-center justify-between gap-3">
          <span className="shrink-0 text-[var(--text-muted)]">Timestamp</span>
          <span className="font-mono text-[11px] text-[var(--text-secondary)] tabular-nums">
            {new Date(log.created_at).toLocaleString()} &middot;{" "}
            {new Date(log.created_at).toISOString().slice(11, 23)}Z
          </span>
        </div>
      </div>

      {/* Attempt Chain / Failover Timeline */}
      {legs.length > 0 && (
        <div className="rounded-xl bg-[var(--bg-elevated)]/65 p-3.5">
          <div className="mb-2 flex items-center justify-between">
            <span className="inline-flex items-center gap-1.5 font-medium text-[var(--text-secondary)]">
              <Repeat className="h-3.5 w-3.5 text-[var(--accent)]" />
              Attempt &amp; failover chain ({legs.length}{" "}
              {legs.length === 1 ? "leg" : "legs"})
            </span>
          </div>
          <div className="space-y-1.5">
            {legs.map((leg, idx) => {
              const legStyle = statusColorStyle(leg.status);
              const isBannedLeg = leg.cooldown_applied?.toLowerCase().includes("auto-disabled");
              return (
                <div
                  key={`${leg.attempt}-${leg.proxy}-${idx}`}
                  className="rounded-lg bg-[var(--bg-surface)] px-3 py-2 font-mono text-[11px]"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <span className="text-[var(--text-muted)]">#{leg.attempt}</span>
                      {leg.account_email && (
                        <span className="font-sans font-semibold text-[var(--accent)]">
                          {leg.account_email}
                        </span>
                      )}
                      <span className="truncate font-semibold text-[var(--text-primary)]">
                        {leg.proxy}
                      </span>
                      {leg.egress_ip && (
                        <span className="text-[var(--token-cache)]">({leg.egress_ip})</span>
                      )}
                    </div>
                    <div className="flex items-center gap-2 tabular-nums">
                      <span
                        className="rounded-full px-2 py-0.5 text-[10px] font-semibold"
                        style={{
                          backgroundColor: legStyle.bg,
                          color: legStyle.fg,
                        }}
                      >
                        {leg.status}
                      </span>
                      <span className="text-[var(--text-muted)]">{formatMs(leg.latency_ms)}</span>
                    </div>
                  </div>
                  <div className="mt-1 flex flex-wrap items-center justify-between gap-2 text-[10px] text-[var(--text-muted)]">
                    <span className="flex flex-wrap items-center gap-2">
                      <span>phase: {leg.phase}</span>
                      {leg.wire_model && (
                        <span className="text-[var(--text-secondary)]">
                          wire: {leg.wire_model}
                          {leg.reasoning_level ? ` (${leg.reasoning_level})` : ""}
                        </span>
                      )}
                    </span>
                    {leg.session_id && <span>{leg.session_id}</span>}
                  </div>
                  {leg.cooldown_applied && (
                    <div
                      className={`mt-1.5 inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[10px] font-medium ${
                        isBannedLeg
                          ? "bg-[var(--danger-soft)] text-[var(--danger)]"
                          : "bg-[var(--warning-soft)] text-[var(--warning)]"
                      }`}
                    >
                      <ShieldAlert className="h-3 w-3 shrink-0" />
                      <span>Action: {leg.cooldown_applied}</span>
                    </div>
                  )}
                  {leg.detail && (
                    <div className="mt-1 break-words text-[10px] text-[var(--danger)]">
                      {leg.detail}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* Error Detail Payload + Copy Error */}
      {log.error_detail && (
        <div className="rounded-xl bg-[var(--danger-soft)] p-3.5">
          <div className="mb-2 flex items-center justify-between gap-2">
            <div>
              <div className="font-semibold text-[var(--danger)]">
                Upstream / Relay Error Payload
              </div>
              {formatCooldownReason(log.error_detail) && (
                <div className="text-[11px] text-[var(--text-secondary)]">
                  {formatCooldownReason(log.error_detail)}
                </div>
              )}
            </div>
            <Button
              variant="secondary"
              size="sm"
              onClick={() =>
                copyWithFeedback("err-raw", log.error_detail || "", "Copied raw error payload")
              }
            >
              {copiedKey === "err-raw" ? (
                <Check className="h-3.5 w-3.5 text-[var(--success)]" />
              ) : (
                <Copy className="h-3.5 w-3.5" />
              )}
              Copy error
            </Button>
          </div>
          <pre className="smooth-scroll max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-[var(--bg-surface)]/85 p-2.5 font-mono text-[11px] text-[var(--text-primary)]">
            {log.error_detail}
          </pre>
        </div>
      )}
    </div>
  );
}
