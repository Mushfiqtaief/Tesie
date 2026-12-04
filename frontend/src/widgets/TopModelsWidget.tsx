import { memo, useMemo } from "react";
import { Cpu } from "lucide-react";
import { Card } from "../components/UiPrimitives";
import type { UsageSummary } from "../types";
import { formatCompactNumber, formatTps } from "../utils/format";

export const TopModelsWidget = memo(function TopModelsWidget({
  usage,
}: {
  usage: UsageSummary | null;
}) {
  const maxModelTokens = useMemo(
    () => Math.max(1, ...(usage?.by_model.map((m) => m.total_tokens) ?? [0])),
    [usage?.by_model],
  );

  return (
    <Card title="Top models" className="h-full">
      {!usage || usage.by_model.length === 0 ? (
        <p className="text-xs text-[var(--text-muted)]">No model usage in this window.</p>
      ) : (
        <div className="space-y-3.5">
          {usage.by_model.slice(0, 6).map((m) => {
            const pct = Math.min(100, Math.round((m.total_tokens / maxModelTokens) * 100));
            return (
              <div key={m.model} className="space-y-1.5">
                <div className="flex items-center justify-between gap-2 text-xs tabular-nums">
                  <span className="inline-flex min-w-0 items-center gap-2 truncate font-mono font-medium text-[var(--text-primary)]">
                    <Cpu className="h-3.5 w-3.5 shrink-0 text-[var(--token-cache)]" />
                    <span className="truncate">{m.model}</span>
                  </span>
                  <span className="shrink-0 font-mono text-[var(--text-secondary)]">
                    {formatCompactNumber(m.total_tokens)} tok &middot;{" "}
                    <span className="text-[var(--speed)]">
                      {formatTps(m.avg_tokens_per_sec)}
                    </span>
                  </span>
                </div>
                <div className="h-2 w-full overflow-hidden rounded-full bg-[var(--bg-elevated)]">
                  <div
                    className="h-full rounded-full bg-[var(--token-cache)] transition-[width] duration-300"
                    style={{ width: `${Math.max(pct, m.total_tokens > 0 ? 6 : 0)}%` }}
                  />
                </div>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
});
