import { memo } from "react";
import type { FreecodeAccountView } from "../types";

interface FreecodePoolsGaugesProps {
  acct: FreecodeAccountView;
  nowMs: number;
}

function formatReset(value?: string | null): string | null {
  if (!value) return null;
  const ms = Date.parse(value);
  if (Number.isNaN(ms)) return null;
  const diff = ms - Date.now();
  if (diff <= 0) return "reset due";
  const hours = Math.floor(diff / 3_600_000);
  const mins = Math.floor((diff % 3_600_000) / 60_000);
  return hours > 0 ? `resets in ${hours}h ${mins}m` : `resets in ${mins}m`;
}

export const FreecodePoolsGauges = memo(function FreecodePoolsGauges({
  acct,
}: FreecodePoolsGaugesProps) {
  const quota = acct.quota;
  if (!quota) {
    return (
      <div className="flex items-center gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/20 px-3 py-2 text-xs text-[var(--text-muted)]">
        <span>No quota snapshot recorded yet. Refresh to sync.</span>
      </div>
    );
  }

  const usedRatio = Math.max(0, Math.min(1, quota.used_ratio ?? 0));
  const usedPct = Math.round(usedRatio * 100);
  const remainingPct = Math.max(0, 100 - usedPct);
  const resetLabel = formatReset(quota.resets_at);

  const barColor = !acct.enabled
    ? "bg-zinc-600"
    : quota.exhausted || usedRatio >= 1
      ? "bg-rose-500"
      : usedRatio >= 0.8
        ? "bg-amber-400"
        : "bg-emerald-400";

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-col gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/30 p-2.5">
        <div className="flex items-center justify-between gap-2 text-xs">
          <span className="font-medium text-[var(--text-secondary)]">Daily Free Allowance</span>
          <span className="font-mono font-semibold tabular-nums text-[var(--text-primary)]">
            {typeof quota.used_ratio === "number" ? `${remainingPct}% left` : "unknown"}
          </span>
        </div>
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-base)]">
          <div
            className={`h-full w-full origin-left rounded-full transition-transform duration-300 ${barColor}`}
            style={{ transform: `scaleX(${Math.max(0, remainingPct) / 100})` }}
          />
        </div>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-[var(--text-muted)]">
          {typeof quota.used_ratio === "number" && <span>{usedPct}% used today</span>}
          {quota.plan && (
            <span className="text-[var(--text-secondary)]">Plan: {quota.plan}</span>
          )}
          {resetLabel && <span className="text-sky-300">{resetLabel}</span>}
          {quota.exhausted && <span className="text-rose-400">Daily limit reached</span>}
        </div>
      </div>

      {(quota.total_tokens != null || quota.total_messages != null) && (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 px-1 text-[11px] text-[var(--text-muted)]">
          {quota.total_tokens != null && (
            <span>{quota.total_tokens.toLocaleString()} tokens total</span>
          )}
          {quota.total_messages != null && <span>{quota.total_messages.toLocaleString()} messages</span>}
        </div>
      )}
    </div>
  );
});
