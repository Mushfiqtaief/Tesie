import { memo, useMemo, useState } from "react";
import { ArrowDown, ArrowUp, Cpu, KeyRound, Layers, Network } from "lucide-react";
import { Card, SegmentedControl } from "../components/UiPrimitives";
import type { UsageSummary } from "../types";
import {
  formatCompactNumber,
  formatNumber,
  formatPct,
  formatTimeAgo,
  formatTps,
} from "../utils/format";
import type { ResolvedProviderMeta } from "./RecentRequestsWidget";

type PivotTab = "model" | "provider" | "apiKey" | "proxy";
type SortField = "name" | "requests" | "prompt" | "cached" | "completion" | "speed" | "lastUsed";

interface PivotRow {
  id: string;
  name: string;
  secondary?: string;
  requests: number;
  successRate: string;
  prompt: number;
  cached: number;
  completion: number;
  speed: number;
  lastUsed: number | null;
}

export const DetailedBreakdownWidget = memo(function DetailedBreakdownWidget({
  usage,
  nowMs,
  resolveProviderMeta,
}: {
  usage: UsageSummary | null;
  nowMs: number;
  resolveProviderMeta: (providerId: string, modelSpec?: string) => ResolvedProviderMeta;
}) {
  const [pivot, setPivot] = useState<PivotTab>("model");
  const [sortField, setSortField] = useState<SortField>("requests");
  const [sortAsc, setSortAsc] = useState(false);

  function toggleSort(field: SortField) {
    if (sortField === field) {
      setSortAsc((a) => !a);
    } else {
      setSortField(field);
      setSortAsc(field === "name");
    }
  }

  function renderSortIcon(field: SortField) {
    if (sortField !== field) return null;
    return sortAsc ? (
      <ArrowUp className="ml-1 inline h-3 w-3" />
    ) : (
      <ArrowDown className="ml-1 inline h-3 w-3" />
    );
  }

  const rawRows: PivotRow[] = useMemo(() => {
    if (!usage) return [];
    switch (pivot) {
      case "model":
        return usage.by_model.map((m) => ({
          id: m.model,
          name: m.model,
          secondary: resolveProviderMeta(m.provider_id, m.model).name,
          requests: m.total_requests,
          successRate: formatPct(m.success_requests, m.total_requests),
          prompt: m.prompt_tokens,
          cached: m.cached_tokens,
          completion: m.completion_tokens,
          speed: m.avg_tokens_per_sec,
          lastUsed: m.last_used_at,
        }));
      case "provider":
        return usage.by_provider.map((p) => ({
          id: p.provider_id,
          name: resolveProviderMeta(p.provider_id).name,
          secondary: p.provider_id,
          requests: p.total_requests,
          successRate: formatPct(p.success_requests, p.total_requests),
          prompt: p.prompt_tokens,
          cached: p.cached_tokens,
          completion: p.completion_tokens,
          speed: p.avg_tokens_per_sec,
          lastUsed: p.last_used_at,
        }));
      case "apiKey":
        return usage.by_api_key.map((k) => ({
          id: k.key_name,
          name: k.key_name,
          secondary: k.key_prefix ? `${k.key_prefix}...` : "Unauthenticated",
          requests: k.total_requests,
          successRate: formatPct(k.success_requests, k.total_requests),
          prompt: k.prompt_tokens,
          cached: k.cached_tokens,
          completion: k.completion_tokens,
          speed: 0,
          lastUsed: k.last_used_at,
        }));
      case "proxy":
        return usage.by_proxy.map((px) => ({
          id: px.proxy_name,
          name: px.proxy_name,
          secondary: px.last_egress_ip || "—",
          requests: px.total_requests,
          successRate: formatPct(px.success_requests, px.total_requests),
          prompt: px.prompt_tokens,
          cached: px.cached_tokens,
          completion: px.completion_tokens,
          speed: px.avg_tokens_per_sec,
          lastUsed: px.last_used_at,
        }));
    }
  }, [pivot, resolveProviderMeta, usage]);

  const sortedRows = useMemo(
    () =>
      [...rawRows].sort((a, b) => {
        const dir = sortAsc ? 1 : -1;
        switch (sortField) {
          case "name":
            return a.name.localeCompare(b.name) * dir;
          case "requests":
            return (a.requests - b.requests) * dir;
          case "prompt":
            return (a.prompt - b.prompt) * dir;
          case "cached":
            return (a.cached - b.cached) * dir;
          case "completion":
            return (a.completion - b.completion) * dir;
          case "speed":
            return (a.speed - b.speed) * dir;
          case "lastUsed":
            return ((a.lastUsed ?? 0) - (b.lastUsed ?? 0)) * dir;
        }
      }),
    [rawRows, sortAsc, sortField],
  );

  return (
    <Card
      title="Detailed breakdown"
      actions={
        <SegmentedControl
          size="sm"
          value={pivot}
          onChange={setPivot}
          options={[
            { value: "model", label: "By Model", icon: <Cpu className="h-3 w-3" /> },
            { value: "provider", label: "By Provider", icon: <Layers className="h-3 w-3" /> },
            { value: "apiKey", label: "By API Key", icon: <KeyRound className="h-3 w-3" /> },
            { value: "proxy", label: "By Proxy / IP", icon: <Network className="h-3 w-3" /> },
          ]}
        />
      }
      noPadding
    >
      {sortedRows.length === 0 ? (
        <div className="p-6 text-xs text-[var(--text-muted)]">
          No usage rows recorded for the selected period.
        </div>
      ) : (
        <div key={pivot} className="animate-tab-switch smooth-scroll overflow-x-auto px-4 pb-4">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="rounded-lg bg-[var(--bg-elevated)]/90 text-[11px] font-medium text-[var(--text-muted)]">
                <th
                  onClick={() => toggleSort("name")}
                  className="cursor-pointer py-2.5 pl-3 pr-3 whitespace-nowrap first:rounded-l-lg hover:text-[var(--text-primary)]"
                >
                  {pivot === "model"
                    ? "Model"
                    : pivot === "provider"
                      ? "Provider"
                      : pivot === "apiKey"
                        ? "API Key"
                        : "Proxy / Egress IP"}
                  {renderSortIcon("name")}
                </th>
                <th
                  onClick={() => toggleSort("requests")}
                  className="cursor-pointer px-3 py-2.5 text-right whitespace-nowrap hover:text-[var(--text-primary)]"
                >
                  Requests{renderSortIcon("requests")}
                </th>
                <th
                  onClick={() => toggleSort("prompt")}
                  className="cursor-pointer px-3 py-2.5 text-right whitespace-nowrap hover:text-[var(--text-primary)]"
                >
                  Input{renderSortIcon("prompt")}
                </th>
                <th
                  onClick={() => toggleSort("cached")}
                  className="cursor-pointer px-3 py-2.5 text-right whitespace-nowrap hover:text-[var(--text-primary)]"
                >
                  Cached{renderSortIcon("cached")}
                </th>
                <th
                  onClick={() => toggleSort("completion")}
                  className="cursor-pointer px-3 py-2.5 text-right whitespace-nowrap hover:text-[var(--text-primary)]"
                >
                  Output{renderSortIcon("completion")}
                </th>
                <th
                  onClick={() => toggleSort("speed")}
                  className="cursor-pointer px-3 py-2.5 text-right whitespace-nowrap hover:text-[var(--text-primary)]"
                >
                  Avg Speed{renderSortIcon("speed")}
                </th>
                <th
                  onClick={() => toggleSort("lastUsed")}
                  className="cursor-pointer py-2.5 pl-3 pr-3 text-right whitespace-nowrap last:rounded-r-lg hover:text-[var(--text-primary)]"
                >
                  Last Used{renderSortIcon("lastUsed")}
                </th>
              </tr>
            </thead>
            <tbody className="tabular-nums">
              {sortedRows.map((row, idx) => (
                <tr
                  key={row.id}
                  className={`tr-row-interactive hover:bg-[var(--bg-hover)]/70 ${
                    idx % 2 === 1 ? "bg-[var(--bg-elevated)]/45" : ""
                  }`}
                >
                  <td className="py-2.5 pl-3 pr-3 first:rounded-l-lg">
                    <div className="font-mono font-medium text-[var(--text-primary)]">
                      {row.name}
                    </div>
                    {row.secondary && (
                      <div className="text-[11px] text-[var(--text-muted)]">
                        {row.secondary}
                      </div>
                    )}
                  </td>
                  <td className="px-3 py-2.5 text-right font-mono whitespace-nowrap text-[var(--text-secondary)]">
                    {formatNumber(row.requests)}{" "}
                    <span className="text-[11px] text-[var(--text-muted)]">
                      ({row.successRate})
                    </span>
                  </td>
                  <td className="px-3 py-2.5 text-right font-mono whitespace-nowrap text-[var(--token-in)]">
                    {formatCompactNumber(row.prompt)}
                  </td>
                  <td className="px-3 py-2.5 text-right font-mono whitespace-nowrap text-[var(--token-cache)]">
                    {formatCompactNumber(row.cached)}
                  </td>
                  <td className="px-3 py-2.5 text-right font-mono whitespace-nowrap text-[var(--token-out)]">
                    {formatCompactNumber(row.completion)}
                  </td>
                  <td className="px-3 py-2.5 text-right font-mono font-semibold whitespace-nowrap text-[var(--speed)]">
                    {formatTps(row.speed)}
                  </td>
                  <td className="py-2.5 pl-3 pr-3 text-right whitespace-nowrap text-[var(--text-muted)] last:rounded-r-lg">
                    {formatTimeAgo(row.lastUsed, nowMs)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </Card>
  );
});
