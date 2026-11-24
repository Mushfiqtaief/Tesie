import { memo, useState } from "react";
import type { CodexAccountView, CodexWindowQuota } from "../types";
import { formatCountdown } from "../utils/format";
import { Sparkles, Loader2, Zap } from "lucide-react";

interface CodexPoolsGaugesProps {
  acct: CodexAccountView;
  nowMs: number;
  onRedeemCredit?: (id: string) => Promise<void>;
}

export const CodexPoolsGauges = memo(function CodexPoolsGauges({
  acct,
  nowMs,
  onRedeemCredit,
}: CodexPoolsGaugesProps) {
  const [isRedeeming, setIsRedeeming] = useState(false);
  const quota = acct.quota;

  if (!quota) {
    return (
      <div className="flex items-center gap-2 px-3 py-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/20 text-xs text-[var(--text-muted)]">
        <span>No quota data recorded yet. Sync to fetch live limits.</span>
      </div>
    );
  }

  const {
    primary_window,
    secondary_window,
    code_review_window,
    spark_window,
    reset_credits_available = 0,
    limit_reached = false,
  } = quota;

  const hasWindows = Boolean(
    primary_window || secondary_window || code_review_window || spark_window,
  );

  const handleRedeem = async () => {
    if (!onRedeemCredit || isRedeeming) return;
    try {
      setIsRedeeming(true);
      await onRedeemCredit(acct.id);
    } finally {
      setIsRedeeming(false);
    }
  };

  const renderGauge = (
    win: CodexWindowQuota | null | undefined,
    fallbackLabel: string,
    dotColor: string,
    barColor: string,
  ) => {
    if (!win) return null;
    const isEnabled = acct.enabled;
    const isCooling = acct.status === "cooling" || win.limit_reached;
    const rawPct = Math.round(win.remaining_percent);
    const pct = !isEnabled ? 0 : Math.max(0, Math.min(100, rawPct));

    const targetMs = win.reset_at
      ? win.reset_at < 1e11
        ? win.reset_at * 1000
        : win.reset_at
      : null;
    const hasReset = targetMs && targetMs > nowMs;
    const isDepleted = pct <= 0 || win.limit_reached;

    let activeBarColor = barColor;
    if (!isEnabled) {
      activeBarColor = "bg-zinc-600";
    } else if (isCooling || pct <= 15) {
      activeBarColor = "bg-rose-500";
    } else if (pct <= 45) {
      activeBarColor = "bg-amber-400";
    }

    const resetCountdown = hasReset ? formatCountdown(targetMs, nowMs) : null;
    const rawLabel = win.label || fallbackLabel;
    const label =
      win.limit_window_seconds === 18000 || /5h|5-hour|session/i.test(rawLabel)
        ? "5h Limit"
        : win.limit_window_seconds === 604800 || /week/i.test(rawLabel)
          ? "Weekly"
          : /code.review/i.test(rawLabel)
            ? "Code Review"
            : rawLabel;
    const tooltip = !isEnabled
      ? `${label}: Account Disabled`
      : isDepleted && hasReset
        ? `${label}: Limit Reached (0%) · Resets in ${resetCountdown}`
        : hasReset
          ? `${label}: ${pct}% remaining · Resets in ${resetCountdown}`
          : `${label}: ${pct}% remaining`;

    return (
      <div
        className="flex items-center justify-between gap-2.5 px-1 min-w-0"
        title={tooltip}
      >
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <span
            className={`h-2 w-2 rounded-full shrink-0 ${
              !isEnabled
                ? "bg-zinc-500"
                : isCooling || pct <= 15
                  ? "bg-rose-400"
                  : dotColor
            }`}
          />
          <span className="text-xs font-medium text-[var(--text-secondary)] truncate">
            {label}
          </span>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          <div className="w-16 h-1.5 bg-[var(--bg-base)] rounded-full overflow-hidden">
            <div
              className={`h-full w-full origin-left rounded-full transition-transform duration-300 ${activeBarColor}`}
              style={{ transform: `scaleX(${pct / 100})` }}
            />
          </div>
          <div className="flex items-center gap-1 font-mono text-xs font-semibold tabular-nums text-right min-w-[36px] justify-end">
            {!isEnabled ? (
              <span className="text-[var(--text-muted)]">0%</span>
            ) : isDepleted && hasReset ? (
              <span className="text-rose-400 flex items-center gap-1">
                <span>0%</span>
                <span className="text-[10px] text-amber-400 font-sans font-normal">
                  ({resetCountdown})
                </span>
              </span>
            ) : (
              <span
                className={
                  pct <= 15
                    ? "text-rose-400"
                    : pct <= 45
                      ? "text-amber-400"
                      : "text-[var(--text-primary)]"
                }
              >
                {pct}%
              </span>
            )}
          </div>
        </div>
      </div>
    );
  };

  const gridCols =
    primary_window && secondary_window ? "grid-cols-1 sm:grid-cols-2" : "grid-cols-1";

  return (
    <div className="flex flex-col gap-2">
      {hasWindows && (
        <div
          className={`grid ${gridCols} gap-2.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/30 p-2.5`}
        >
          {primary_window &&
            renderGauge(
              primary_window,
              "Session Limit (5h)",
              "bg-emerald-400",
              "bg-emerald-400",
            )}
          {secondary_window &&
            renderGauge(
              secondary_window,
              "Weekly Limit (7d)",
              "bg-purple-400",
              "bg-purple-400",
            )}
          {code_review_window &&
            renderGauge(
              code_review_window,
              "Code Review Limit",
              "bg-blue-400",
              "bg-blue-400",
            )}
          {spark_window &&
            renderGauge(
              spark_window,
              "Spark Window",
              "bg-amber-400",
              "bg-amber-400",
            )}
        </div>
      )}

      {/* Reset Credits Bar (if any credits or limit reached) */}
      {(reset_credits_available > 0 || (limit_reached && onRedeemCredit)) && (
        <div className="flex items-center justify-between gap-2 px-3 py-1.5 rounded-lg border border-amber-500/20 bg-amber-500/5 text-xs">
          <div className="flex items-center gap-1.5 text-amber-400 font-medium">
            <Zap className="h-3.5 w-3.5 shrink-0" />
            <span>
              {reset_credits_available}{" "}
              {reset_credits_available === 1 ? "Reset Credit" : "Reset Credits"} Available
            </span>
          </div>

          {onRedeemCredit && reset_credits_available > 0 && (
            <button
              onClick={handleRedeem}
              disabled={isRedeeming}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-[11px] font-medium bg-amber-500/15 hover:bg-amber-500/25 text-amber-300 border border-amber-500/30 transition-colors disabled:opacity-50 cursor-pointer"
              title="Redeem 1 credit to immediately reset rate limit cooldown"
            >
              {isRedeeming ? (
                <Loader2 className="h-3 w-3 animate-spin" />
              ) : (
                <Sparkles className="h-3 w-3" />
              )}
              <span>Redeem 1 Credit</span>
            </button>
          )}
        </div>
      )}
    </div>
  );
});
