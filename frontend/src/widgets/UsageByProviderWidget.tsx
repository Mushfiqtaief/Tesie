import { memo, useMemo } from "react";
import { ProviderIcon } from "../components/ProviderIcon";
import { Card } from "../components/UiPrimitives";
import type { UsageSummary } from "../types";
import { formatCompactNumber, formatMs, formatTps } from "../utils/format";
import type { ResolvedProviderMeta } from "./RecentRequestsWidget";

export const UsageByProviderWidget = memo(function UsageByProviderWidget({
  usage,
  resolveProviderMeta,
}: {
  usage: UsageSummary | null;
  resolveProviderMeta: (providerId: string, modelSpec?: string) => ResolvedProviderMeta;
}) {
  const maxProviderTokens = useMemo(
    () => Math.max(1, ...(usage?.by_provider.map((p) => p.total_tokens) ?? [0])),
    [usage?.by_provider],
  );

  return (
    <Card title="Usage by provider" className="h-full">
      {!usage || usage.by_provider.length === 0 ? (
        <p className="text-xs text-[var(--text-muted)]">No provider traffic in this window.</p>
      ) : (
        <div className="space-y-3.5">
          {usage.by_provider.map((p) => {
            const pct = Math.min(100, Math.round((p.total_tokens / maxProviderTokens) * 100));
            const meta = resolveProviderMeta(p.provider_id);
            return (
              <div key={p.provider_id} className="space-y-1.5">
                <div className="flex items-center justify-between gap-2 text-xs tabular-nums">
                  <span className="inline-flex min-w-0 items-center gap-2 font-medium text-[var(--text-primary)]">
                    <ProviderIcon
                      src={meta.logo}
                      name={meta.name}
                      color={meta.color}
                      isCombo={meta.isCombo}
                      size={18}
                    />
                    <span className="truncate">{meta.name}</span>
                  </span>
                  <span className="shrink-0 font-mono text-[var(--text-secondary)]">
                    {formatCompactNumber(p.total_tokens)} tok &middot;{" "}
                    <span className="text-[var(--speed)]">
                      {formatTps(p.avg_tokens_per_sec)}
                    </span>
                  </span>
                </div>
                <div className="h-2 w-full overflow-hidden rounded-full bg-[var(--bg-elevated)]">
                  <div
                    className="h-full rounded-full bg-[var(--accent)] transition-[width] duration-300"
                    style={{ width: `${Math.max(pct, p.total_tokens > 0 ? 6 : 0)}%` }}
                  />
                </div>
                <div className="flex justify-between text-[11px] text-[var(--text-muted)] tabular-nums">
                  <span>
                    {p.success_requests}/{p.total_requests} OK ({p.rate_limited_requests} 429)
                  </span>
                  <span>TTFT {formatMs(p.avg_ttft_ms)}</span>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
});
