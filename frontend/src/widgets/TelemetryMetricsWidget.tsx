import { memo } from "react";
import { Activity, ArrowDownLeft, ArrowUpRight, Database, Zap } from "lucide-react";
import type { UsageSummary } from "../types";
import {
  formatCompactNumber,
  formatMs,
  formatNumber,
  formatPct,
  formatTps,
} from "../utils/format";

export const TelemetryMetricsWidget = memo(function TelemetryMetricsWidget({
  usage,
}: {
  usage: UsageSummary | null;
}) {
  const totalRequests = usage?.total_requests ?? 0;
  const successRequests = usage?.success_requests ?? 0;
  const rateLimited = usage?.rate_limited_requests ?? 0;
  const promptTokens = usage?.prompt_tokens ?? 0;
  const cachedTokens = usage?.cached_tokens ?? 0;
  const completionTokens = usage?.completion_tokens ?? 0;
  const grossInputTokens = promptTokens + cachedTokens;

  return (
    <div className="grid grid-cols-1 gap-3 @[420px]:grid-cols-2 @[640px]:grid-cols-3 @[960px]:grid-cols-5">
      <div className="tr-surface-card tr-card-interactive rounded-2xl px-4 py-3.5 hover:bg-[var(--bg-elevated)]/85">
        <div className="flex items-center justify-between text-xs font-medium text-[var(--text-muted)]">
          <span>Total requests</span>
          <Activity className="h-3.5 w-3.5 text-[var(--accent)]" />
        </div>
        <div className="mt-1.5 font-mono text-2xl font-semibold tracking-tight text-[var(--text-primary)] tabular-nums">
          {formatNumber(totalRequests)}
        </div>
        <div className="mt-1 text-[11px] text-[var(--text-muted)] tabular-nums">
          {formatPct(successRequests, totalRequests)} OK &middot; {rateLimited} rate-limited
        </div>
      </div>

      <div className="tr-surface-card tr-card-interactive rounded-2xl px-4 py-3.5 hover:bg-[var(--bg-elevated)]/85">
        <div className="flex items-center justify-between text-xs font-medium text-[var(--text-muted)]">
          <span>Input tokens</span>
          <ArrowUpRight className="h-3.5 w-3.5 text-[var(--token-in)]" />
        </div>
        <div className="mt-1.5 font-mono text-2xl font-semibold tracking-tight text-[var(--token-in)] tabular-nums">
          {formatCompactNumber(promptTokens)}
        </div>
        <div className="mt-1 text-[11px] text-[var(--text-muted)] tabular-nums">
          {formatCompactNumber(grossInputTokens)} gross context
        </div>
      </div>

      <div className="tr-surface-card tr-card-interactive rounded-2xl px-4 py-3.5 hover:bg-[var(--bg-elevated)]/85">
        <div className="flex items-center justify-between text-xs font-medium text-[var(--text-muted)]">
          <span>Cached tokens</span>
          <Database className="h-3.5 w-3.5 text-[var(--token-cache)]" />
        </div>
        <div className="mt-1.5 font-mono text-2xl font-semibold tracking-tight text-[var(--token-cache)] tabular-nums">
          {formatCompactNumber(cachedTokens)}
        </div>
        <div className="mt-1 text-[11px] text-[var(--text-muted)] tabular-nums">
          {formatPct(cachedTokens, grossInputTokens)} cache read hit
        </div>
      </div>

      <div className="tr-surface-card tr-card-interactive rounded-2xl px-4 py-3.5 hover:bg-[var(--bg-elevated)]/85">
        <div className="flex items-center justify-between text-xs font-medium text-[var(--text-muted)]">
          <span>Output tokens</span>
          <ArrowDownLeft className="h-3.5 w-3.5 text-[var(--token-out)]" />
        </div>
        <div className="mt-1.5 font-mono text-2xl font-semibold tracking-tight text-[var(--token-out)] tabular-nums">
          {formatCompactNumber(completionTokens)}
        </div>
        <div className="mt-1 text-[11px] text-[var(--text-muted)] tabular-nums">
          {formatCompactNumber(usage?.total_tokens ?? 0)} total combined
        </div>
      </div>

      <div className="tr-surface-card tr-card-interactive rounded-2xl px-4 py-3.5 hover:bg-[var(--bg-elevated)]/85">
        <div className="flex items-center justify-between text-xs font-medium text-[var(--text-muted)]">
          <span>Generation speed</span>
          <Zap className="h-3.5 w-3.5 text-[var(--speed)]" />
        </div>
        <div className="mt-1.5 font-mono text-2xl font-semibold tracking-tight text-[var(--speed)] tabular-nums">
          {usage && usage.avg_tokens_per_sec > 0
            ? `${usage.avg_tokens_per_sec.toFixed(1)} tok/s`
            : "—"}
        </div>
        <div className="mt-1 text-[11px] text-[var(--text-muted)] tabular-nums">
          Peak {usage ? formatTps(usage.peak_tokens_per_sec) : "—"} &middot; TTFT{" "}
          {usage ? formatMs(usage.avg_ttft_ms) : "—"}
        </div>
      </div>
    </div>
  );
});
