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

  const hasFreebucks =
    typeof quota.freebucks_daily_limit === "number" && quota.freebucks_daily_limit > 0;
  const fbLimit = hasFreebucks ? quota.freebucks_daily_limit! : 0;
  const fbRemaining = hasFreebucks
    ? Math.max(
        0,
        typeof quota.freebucks_daily_remaining === "number"
          ? quota.freebucks_daily_remaining
          : fbLimit - (quota.freebucks_daily_spent || 0),
      )
    : 0;
  const fbPct = hasFreebucks ? Math.round((fbRemaining / fbLimit) * 100) : 0;
  const fbWallet = quota.freebucks_wallet_balance || 0;

  const barColor =
    !acct.enabled
      ? "bg-zinc-600"
      : quota.limit_reached || remaining === 0
        ? "bg-rose-500"
        : pct <= 40
          ? "bg-amber-400"
          : "bg-emerald-400";

  const fbBarColor =
    !acct.enabled
      ? "bg-zinc-600"
      : fbRemaining <= 0
        ? "bg-rose-500"
        : fbPct <= 25
          ? "bg-amber-400"
          : "bg-sky-400";

  return (
    <div className="flex flex-col gap-2">
      {quota.verification_required && (
        <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
          Account verification required
          {quota.verification_kind ? ` (${quota.verification_kind})` : ""} — verify at{" "}
          <span className="font-mono underline">freebuff.com/verify-phone</span>
        </div>
      )}

      <div className="flex flex-col gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/30 p-2.5">
        <div className="flex items-center justify-between gap-2 text-xs">
          <span className="font-medium text-[var(--text-secondary)]">
            {quota.session_pool_label ? `${quota.session_pool_label} Sessions` : "Daily Free Sessions"}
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
          <span>{used} used</span>
          {quota.access_tier && (
            <span className="text-[var(--text-secondary)]">Tier: {quota.access_tier}</span>
          )}
          {sessionLive && remainingSec !== null && (
            <span className="text-emerald-400">
              Active session · {Math.floor(remainingSec / 60)}m {remainingSec % 60}s left
            </span>
          )}
          {quota.limit_reached && !quota.verification_required && (
            <span className="text-rose-400">Daily limit reached</span>
          )}
        </div>
      </div>

      {hasFreebucks && (
        <div className="flex flex-col gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/30 p-2.5">
          <div className="flex items-center justify-between gap-2 text-xs">
            <span className="font-medium text-[var(--text-secondary)]">Freebucks (daily)</span>
            <span className="font-mono font-semibold tabular-nums text-[var(--text-primary)]">
              {Math.round(fbRemaining)}/{Math.round(fbLimit)} left
            </span>
          </div>
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-base)]">
            <div
              className={`h-full w-full origin-left rounded-full transition-transform duration-300 ${fbBarColor}`}
              style={{ transform: `scaleX(${Math.min(1, fbPct / 100)})` }}
            />
          </div>
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-[var(--text-muted)]">
            <span>{Math.round(quota.freebucks_daily_spent ?? fbLimit - fbRemaining)} spent today</span>
            {fbWallet > 0 && <span className="text-sky-300">+{Math.round(fbWallet)} wallet</span>}
            {typeof quota.freebucks_balance === "number" && (
              <span className="text-[var(--text-secondary)]">
                Balance: {Math.round(quota.freebucks_balance)}
              </span>
            )}
          </div>
        </div>
      )}
    </div>
  );
});
