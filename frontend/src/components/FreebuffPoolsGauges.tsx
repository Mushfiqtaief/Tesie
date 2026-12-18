import { memo } from "react";
import type { FreebuffAccountView } from "../types";

interface FreebuffPoolsGaugesProps {
  acct: FreebuffAccountView;
  nowMs: number;
}

export const FreebuffPoolsGauges = memo(function FreebuffPoolsGauges({
  acct,
  nowMs,
}: FreebuffPoolsGaugesProps) {
  const quota = acct.quota;
  if (!quota) {
    return (
      <div className="flex items-center gap-2 px-3 py-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/20 text-xs text-[var(--text-muted)]">
        <span>No quota snapshot recorded yet. Refresh to sync.</span>
      </div>
    );
  }

  const total = Math.max(1, quota.limited_sessions_total || 5);
  const used = Math.min(total, Math.max(0, quota.limited_sessions_used_today || 0));
  const remaining = Math.max(0, total - used);
  const pct = Math.round((remaining / total) * 100);
  const active = quota.active_session;
  const sessionLive = Boolean(active?.expires_at && active.expires_at > nowMs);
  const remainingSec = active?.expires_at
    ? Math.max(0, Math.floor((active.expires_at - nowMs) / 1000))
    : null;

  const barColor =
    !acct.enabled
      ? "bg-zinc-600"
      : quota.limit_reached || remaining === 0
        ? "bg-rose-500"
        : pct <= 40
          ? "bg-amber-400"
          : "bg-emerald-400";

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-col gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/30 p-2.5">
        <div className="flex items-center justify-between gap-2 text-xs">
          <span className="font-medium text-[var(--text-secondary)]">
            Daily Free Sessions
          </span>
          <span className="font-mono font-semibold tabular-nums text-[var(--text-primary)]">
            {remaining}/{total} left
          </span>
        </div>
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-base)]">
          <div
            className={`h-full w-full origin-left rounded-full transition-transform duration-300 ${barColor}`}
            style={{ transform: `scaleX(${pct / 100})` }}
          />
        </div>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-[var(--text-muted)]">
          <span>{used} used today</span>
          {quota.access_tier && <span className="text-[var(--text-secondary)]">Tier: {quota.access_tier}</span>}
          {sessionLive && remainingSec !== null && (
            <span className="text-emerald-400">
              Active session · {Math.floor(remainingSec / 60)}m {remainingSec % 60}s left
            </span>
          )}
          {quota.limit_reached && (
            <span className="text-rose-400">Daily limit reached</span>
          )}
        </div>
      </div>
    </div>
  );
});
