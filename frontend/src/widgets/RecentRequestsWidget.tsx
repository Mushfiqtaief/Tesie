import { memo, useId, useMemo, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import { Activity, ChevronRight, Repeat } from "lucide-react";
import { ProviderIcon } from "../components/ProviderIcon";
import { useLiveClock } from "../hooks/useLiveClock";
import type { ActiveRequestInfo, UsageLogRecord } from "../types";
import {
  formatClockTime,
  formatCompactNumber,
  formatTimeAgo,
} from "../utils/format";

type ActivityTab = "streaming" | "recent";

export interface ResolvedProviderMeta {
  name: string;
  logo?: string;
  color?: string;
  isCombo: boolean;
}

export const RecentRequestsWidget = memo(function RecentRequestsWidget({
  activeRequests,
  recentLogs,
  nowMs: parentNowMs,
  resolveProviderMeta,
  onSelectLog,
  onOpenAllLogs,
}: {
  activeRequests: ActiveRequestInfo[];
  recentLogs: UsageLogRecord[];
  nowMs: number;
  resolveProviderMeta: (providerId: string, modelSpec?: string) => ResolvedProviderMeta;
  onSelectLog: (log: UsageLogRecord) => void;
  onOpenAllLogs: () => void;
}) {
  const [activeTab, setActiveTab] = useState<ActivityTab>("recent");
  const streamingTabRef = useRef<HTMLButtonElement | null>(null);
  const recentTabRef = useRef<HTMLButtonElement | null>(null);
  const streamingTabId = useId();
  const recentTabId = useId();

  // Live 1s elapsed timer only while viewing active streams
  const liveStreamClockMs = useLiveClock(
    1_000,
    activeTab === "streaming" && activeRequests.length > 0,
  );
  const streamNowMs =
    activeTab === "streaming" && activeRequests.length > 0
      ? liveStreamClockMs
      : parentNowMs;

  // Enforce 2xx-only in Recent requests
  const succeededRecent = useMemo(
    () =>
      recentLogs
        .filter((r) => r.status_code >= 200 && r.status_code < 300)
        .slice(0, 40),
    [recentLogs],
  );

  function handleTabKeyDown(e: KeyboardEvent<HTMLButtonElement>, current: ActivityTab) {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight" && e.key !== "Home" && e.key !== "End") {
      return;
    }
    e.preventDefault();
    const next: ActivityTab =
      e.key === "Home"
        ? "streaming"
        : e.key === "End"
          ? "recent"
          : current === "streaming"
            ? "recent"
            : "streaming";
    setActiveTab(next);
    (next === "streaming" ? streamingTabRef : recentTabRef).current?.focus();
  }

  return (
    <section className="tr-surface-card flex h-full min-w-0 flex-col overflow-hidden rounded-2xl p-4">
      {/* Top Pill Tabs + All Logs Action */}
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <div
          role="tablist"
          aria-label="Request activity"
          className="flex flex-wrap items-center gap-1.5"
        >
          <button
            ref={streamingTabRef}
            id={streamingTabId}
            type="button"
            role="tab"
            aria-selected={activeTab === "streaming"}
            tabIndex={activeTab === "streaming" ? 0 : -1}
            onClick={() => setActiveTab("streaming")}
            onKeyDown={(e) => handleTabKeyDown(e, "streaming")}
            className={`relative inline-flex items-center gap-2 rounded-full px-3.5 py-1.5 text-xs font-medium transition-colors ${
              activeTab === "streaming"
                ? "bg-[var(--text-primary)] text-[var(--bg-canvas)] shadow-2xs"
                : "bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            }`}
          >
            <span className="inline-flex items-center gap-1.5 font-mono font-semibold tabular-nums">
              {activeRequests.length > 0 && (
                <span
                  aria-hidden="true"
                  className="h-1.5 w-1.5 rounded-full bg-cyan-400 animate-pulse"
                />
              )}
              {activeRequests.length}
            </span>
            <span>Streaming</span>
          </button>

          <button
            ref={recentTabRef}
            id={recentTabId}
            type="button"
            role="tab"
            aria-selected={activeTab === "recent"}
            tabIndex={activeTab === "recent" ? 0 : -1}
            onClick={() => setActiveTab("recent")}
            onKeyDown={(e) => handleTabKeyDown(e, "recent")}
            className={`relative inline-flex items-center gap-2 rounded-full px-3.5 py-1.5 text-xs font-medium transition-colors ${
              activeTab === "recent"
                ? "bg-[var(--text-primary)] text-[var(--bg-canvas)] shadow-2xs"
                : "bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            }`}
          >
            <span className="font-mono font-semibold tabular-nums">
              {succeededRecent.length}
            </span>
            <span>Recent requests</span>
          </button>
        </div>

        <button
          type="button"
          onClick={onOpenAllLogs}
          className="inline-flex items-center gap-0.5 text-xs font-medium text-[var(--accent)] hover:underline"
        >
          All logs
          <ChevronRight className="h-3.5 w-3.5" />
        </button>
      </div>

      {/* Panel 1: Streaming Requests */}
      <div
        role="tabpanel"
        aria-labelledby={streamingTabId}
        hidden={activeTab !== "streaming"}
        tabIndex={activeTab === "streaming" && activeRequests.length === 0 ? 0 : undefined}
        className="min-w-0 flex-1 overflow-x-hidden"
      >
        {/* Rounded Header Bar */}
        <div className="grid grid-cols-[64px_minmax(92px,0.85fr)_minmax(0,1.4fr)_64px] items-center gap-2.5 rounded-lg bg-[var(--bg-elevated)]/90 px-3 py-2 text-[11px] font-medium text-[var(--text-muted)]">
          <span>Time</span>
          <span>Source</span>
          <span>Target</span>
          <span className="text-right">Elapsed</span>
        </div>

        {activeRequests.length === 0 ? (
          <div className="flex min-h-[260px] flex-col items-center justify-center gap-2 p-6 text-center text-xs text-[var(--text-muted)]">
            <Activity className="h-5 w-5 text-[var(--text-muted)]/60" />
            <span>No active streaming requests right now.</span>
          </div>
        ) : (
          <div className="smooth-scroll mt-1 max-h-[380px] space-y-0.5 overflow-x-hidden overflow-y-auto pr-0.5 tabular-nums">
            {activeRequests.map((req, idx) => {
              const meta = resolveProviderMeta(req.provider_id, req.model);
              const elapsedSec = Math.max(0, (streamNowMs - req.started_at) / 1000);
              return (
                <div
                  key={req.request_id}
                  className={`grid grid-cols-[64px_minmax(92px,0.85fr)_minmax(0,1.4fr)_64px] items-center gap-2.5 rounded-lg px-3 py-2 text-xs ${
                    idx % 2 === 1 ? "bg-[var(--bg-elevated)]/45" : ""
                  }`}
                >
                  <span className="font-mono text-[11.5px] text-[var(--text-muted)]">
                    {formatClockTime(req.started_at)}
                  </span>

                  <span className="flex min-w-0 items-center gap-2">
                    <ProviderIcon
                      src={meta.logo}
                      name={meta.name}
                      color={meta.color}
                      isCombo={meta.isCombo}
                      size={20}
                    />
                    <span className="truncate font-medium text-[var(--text-primary)]">
                      {meta.name}
                    </span>
                  </span>

                  <span
                    className="min-w-0 truncate font-mono text-[11.5px] text-[var(--text-primary)]"
                    title={req.model}
                  >
                    {req.model}
                  </span>

                  <span className="inline-flex items-center justify-end gap-1.5 text-right font-mono text-[11.5px] font-medium text-cyan-400">
                    <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-cyan-400 animate-pulse" />
                    {elapsedSec.toFixed(1)}s
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Panel 2: Recent Completed 2xx Requests */}
      <div
        role="tabpanel"
        aria-labelledby={recentTabId}
        hidden={activeTab !== "recent"}
        tabIndex={activeTab === "recent" && succeededRecent.length === 0 ? 0 : undefined}
        className="min-w-0 flex-1 overflow-x-hidden"
      >
        {/* Rounded Header Bar */}
        <div className="hidden grid-cols-[60px_minmax(84px,0.8fr)_minmax(0,1.2fr)_118px] items-center gap-2.5 rounded-lg bg-[var(--bg-elevated)]/90 px-3 py-2 text-[11px] font-medium text-[var(--text-muted)] @[420px]:grid">
          <span>Time</span>
          <span>Source</span>
          <span>Target</span>
          <span className="text-right">Traffic</span>
        </div>

        {succeededRecent.length === 0 ? (
          <div className="flex min-h-[260px] flex-col items-center justify-center gap-2 p-6 text-center text-xs text-[var(--text-muted)]">
            <Activity className="h-5 w-5 text-[var(--text-muted)]/60" />
            <span>No completed requests in this period yet.</span>
          </div>
        ) : (
          <div className="smooth-scroll mt-1 max-h-[380px] space-y-0.5 overflow-x-hidden overflow-y-auto pr-0.5 tabular-nums">
            {succeededRecent.map((r, idx) => {
              const attempts = r.attempt_count ?? 1;
              const meta = resolveProviderMeta(r.provider_id, r.model);
              const totalTok = r.total_tokens || r.prompt_tokens + r.completion_tokens;
              return (
                <button
                  key={r.id}
                  type="button"
                  onClick={() => onSelectLog(r)}
                  className={`tr-row-interactive grid w-full grid-cols-[60px_minmax(0,1fr)_auto] items-center gap-2 rounded-lg px-3 py-2 text-left text-xs transition-colors hover:bg-[var(--bg-hover)]/80 focus:outline-none focus-visible:bg-[var(--bg-hover)] @[420px]:grid-cols-[60px_minmax(84px,0.8fr)_minmax(0,1.2fr)_118px] @[420px]:gap-2.5 ${
                    idx % 2 === 1 ? "bg-[var(--bg-elevated)]/45" : ""
                  }`}
                >
                  <span
                    className="font-mono text-[11.5px] text-[var(--text-muted)]"
                    title={formatTimeAgo(r.created_at, parentNowMs)}
                  >
                    {formatClockTime(r.created_at)}
                  </span>

                  <span className="flex min-w-0 items-center gap-2">
                    <ProviderIcon
                      src={meta.logo}
                      name={meta.name}
                      color={meta.color}
                      isCombo={meta.isCombo}
                      size={20}
                    />
                    <span className="truncate font-medium text-[var(--text-primary)]">
                      {meta.name}
                    </span>
                  </span>

                  <span className="hidden min-w-0 items-center gap-1.5 @[420px]:flex">
                    <span
                      className="truncate font-mono text-[11.5px] text-[var(--text-primary)]"
                      title={r.model}
                    >
                      {r.model}
                    </span>
                    {attempts > 1 && (
                      <span
                        className="inline-flex shrink-0 items-center gap-0.5 rounded bg-[var(--bg-elevated)] px-1 py-0.5 font-mono text-[9.5px] text-[var(--warning)]"
                        title={`${attempts} failover attempts`}
                      >
                        <Repeat className="h-2.5 w-2.5" />
                        {attempts}
                      </span>
                    )}
                  </span>

                  <span
                    className="inline-flex items-center justify-end gap-1.5 font-mono text-[11.5px] whitespace-nowrap"
                    title={`Model: ${r.model} · In: ${r.prompt_tokens} · Cached: ${r.cached_tokens} · Out: ${r.completion_tokens} · Total: ${totalTok}${r.tokens_per_sec ? ` · ${r.tokens_per_sec.toFixed(1)} tok/s` : ""}`}
                  >
                    <span className="text-[var(--token-in)]">
                      &uarr;{formatCompactNumber(r.prompt_tokens)}
                    </span>
                    <span className="text-[var(--token-out)]">
                      &darr;{formatCompactNumber(r.completion_tokens)}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>
    </section>
  );
});
