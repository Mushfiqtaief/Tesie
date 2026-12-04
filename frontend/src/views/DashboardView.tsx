import { memo, useCallback, useEffect, useMemo, useState } from "react";
import type { DragEvent } from "react";
import { Check, LayoutGrid, Pencil, Plus, RotateCcw } from "lucide-react";
import { LogDiagnosticContent } from "../components/LogDiagnosticContent";
import { DashboardSkeleton } from "../components/Skeleton";
import { Button, EmptyState, SegmentedControl, SlideOverDrawer } from "../components/UiPrimitives";
import { useLiveClock } from "../hooks/useLiveClock";
import type {
  ProviderCatalogItem,
  TopologyResponse,
  UsageLogRecord,
  UsagePeriod,
  UsageSummary,
} from "../types";
import { getProviderLogo, providerDisplayName } from "../utils/format";
import { AddWidgetModal } from "../widgets/AddWidgetModal";
import { DetailedBreakdownWidget } from "../widgets/DetailedBreakdownWidget";
import { LiveTopologyWidget } from "../widgets/LiveTopologyWidget";
import {
  RecentRequestsWidget,
  type ResolvedProviderMeta,
} from "../widgets/RecentRequestsWidget";
import {
  ALL_WIDGET_IDS,
  DEFAULT_WIDGET_LAYOUT,
  loadWidgetLayout,
  saveWidgetLayout,
  WIDGET_DEFINITIONS,
  type WidgetId,
  type WidgetLayoutItem,
} from "../widgets/registry";
import { TelemetryMetricsWidget } from "../widgets/TelemetryMetricsWidget";
import { TopModelsWidget } from "../widgets/TopModelsWidget";
import { UsageByProviderWidget } from "../widgets/UsageByProviderWidget";
import { UsageChartWidget } from "../widgets/UsageChartWidget";
import { WidgetFrame } from "../widgets/WidgetFrame";

export const DashboardView = memo(function DashboardView({
  period,
  onChangePeriod,
  usage,
  topology,
  providers,
  loading,
  nowMs: nowMsProp,
  onInspectProviderQuota,
  onOpenAllLogs,
}: {
  period: UsagePeriod;
  onChangePeriod: (p: UsagePeriod) => void;
  usage: UsageSummary | null;
  topology: TopologyResponse | null;
  providers?: ProviderCatalogItem[];
  loading: boolean;
  nowMs?: number;
  onInspectProviderQuota: (providerId: string) => void;
  onOpenAllLogs: () => void;
}) {
  const internalNowMs = useLiveClock(10_000, nowMsProp === undefined);
  const nowMs = nowMsProp ?? internalNowMs;

  const [selectedLog, setSelectedLog] = useState<UsageLogRecord | null>(null);
  const [layout, setLayout] = useState<WidgetLayoutItem[]>(() => loadWidgetLayout());
  const [editMode, setEditMode] = useState(false);
  const [addModalOpen, setAddModalOpen] = useState(false);
  const [draggedId, setDraggedId] = useState<WidgetId | null>(null);
  const [dragOverId, setDragOverId] = useState<WidgetId | null>(null);

  useEffect(() => {
    saveWidgetLayout(layout);
  }, [layout]);

  const catalogById = useMemo(
    () => new Map((providers ?? []).map((p) => [p.id.toLowerCase(), p])),
    [providers],
  );
  const providerMetaById = useMemo(
    () => new Map((topology?.providers ?? []).map((p) => [p.id.toLowerCase(), p])),
    [topology?.providers],
  );

  const resolveProviderMeta = useCallback(
    (providerId: string, modelSpec?: string): ResolvedProviderMeta => {
      const rawId = (providerId || "").trim();
      const lower = rawId.toLowerCase();
      const fromTopology = providerMetaById.get(lower);
      const fromCatalog = catalogById.get(lower);
      const isCombo = lower === "combo" && !fromTopology && !fromCatalog;
      const name =
        fromTopology?.name ||
        fromCatalog?.name ||
        providerDisplayName(rawId || "opencode");
      const logo =
        fromTopology?.logo ||
        fromCatalog?.favicon_url ||
        fromCatalog?.logo ||
        (lower.startsWith("cp-")
          ? undefined
          : getProviderLogo(rawId || modelSpec || "opencode"));
      const color = fromTopology?.color || fromCatalog?.color;
      return { name, logo, color, isCombo };
    },
    [catalogById, providerMetaById],
  );

  const hiddenCount = ALL_WIDGET_IDS.length - layout.length;

  function moveWidget(index: number, delta: -1 | 1) {
    const target = index + delta;
    if (target < 0 || target >= layout.length) return;
    setLayout((prev) => {
      const next = [...prev];
      const [moved] = next.splice(index, 1);
      next.splice(target, 0, moved);
      return next;
    });
  }

  function toggleWidgetSpan(id: WidgetId) {
    const def = WIDGET_DEFINITIONS[id];
    if (def.allowedSpans.length < 2) return;
    setLayout((prev) =>
      prev.map((item) =>
        item.id === id ? { ...item, span: item.span === 6 ? 12 : 6 } : item,
      ),
    );
  }

  function removeWidget(id: WidgetId) {
    setLayout((prev) => prev.filter((item) => item.id !== id));
  }

  function addWidget(id: WidgetId) {
    const def = WIDGET_DEFINITIONS[id];
    setLayout((prev) => {
      if (prev.some((item) => item.id === id)) return prev;
      return [...prev, { id, span: def.defaultSpan }];
    });
  }

  function resetLayout() {
    setLayout(DEFAULT_WIDGET_LAYOUT);
  }

  function handleDropOn(targetId: WidgetId, e: DragEvent<HTMLDivElement>) {
    e.preventDefault();
    setDragOverId(null);
    if (!draggedId || draggedId === targetId) {
      setDraggedId(null);
      return;
    }
    setLayout((prev) => {
      const fromIdx = prev.findIndex((i) => i.id === draggedId);
      const toIdx = prev.findIndex((i) => i.id === targetId);
      if (fromIdx === -1 || toIdx === -1) return prev;
      const next = [...prev];
      const [moved] = next.splice(fromIdx, 1);
      next.splice(toIdx, 0, moved);
      return next;
    });
    setDraggedId(null);
  }

  function renderWidgetContent(id: WidgetId) {
    switch (id) {
      case "telemetry-metrics":
        return <TelemetryMetricsWidget usage={usage} />;
      case "live-topology":
        return (
          <LiveTopologyWidget
            topology={topology}
            providers={providers}
            onSelectProvider={onInspectProviderQuota}
          />
        );
      case "recent-requests":
        return (
          <RecentRequestsWidget
            activeRequests={topology?.active_requests ?? []}
            recentLogs={usage?.recent ?? []}
            nowMs={nowMs}
            resolveProviderMeta={resolveProviderMeta}
            onSelectLog={setSelectedLog}
            onOpenAllLogs={onOpenAllLogs}
          />
        );
      case "usage-chart":
        return <UsageChartWidget buckets={usage?.timeseries ?? []} />;
      case "usage-by-provider":
        return (
          <UsageByProviderWidget
            usage={usage}
            resolveProviderMeta={resolveProviderMeta}
          />
        );
      case "top-models":
        return <TopModelsWidget usage={usage} />;
      case "detailed-breakdown":
        return (
          <DetailedBreakdownWidget
            usage={usage}
            nowMs={nowMs}
            resolveProviderMeta={resolveProviderMeta}
          />
        );
    }
  }

  if (!usage && loading) {
    return <DashboardSkeleton />;
  }

  return (
    <div className="space-y-5">
      {/* Period Switcher & Dashboard Widget Editor Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        {editMode ? (
          <span className="inline-flex items-center gap-2 rounded-lg border border-[color-mix(in_srgb,var(--accent)_35%,transparent)] bg-[var(--accent-soft)] px-3 py-1.5 text-xs font-medium text-[var(--accent)]">
            <LayoutGrid className="h-3.5 w-3.5" />
            Editing layout — drag widgets or use controls to reorder, resize, or hide
          </span>
        ) : (
          <span className="text-xs font-medium text-[var(--text-muted)]">
            Gateway telemetry window
          </span>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <SegmentedControl
            size="sm"
            value={period}
            onChange={onChangePeriod}
            options={[
              { value: "today", label: "Today" },
              { value: "24h", label: "24h" },
              { value: "7d", label: "7D" },
              { value: "30d", label: "30D" },
              { value: "all", label: "All" },
            ]}
          />

          {editMode ? (
            <>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => setAddModalOpen(true)}
              >
                <Plus className="h-3.5 w-3.5" />
                Add widget
                {hiddenCount > 0 && (
                  <span className="rounded-full bg-[var(--accent-soft)] px-1.5 py-0.2 font-mono text-[10px] text-[var(--accent)]">
                    {hiddenCount}
                  </span>
                )}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                onClick={resetLayout}
                title="Restore default dashboard widget layout"
              >
                <RotateCcw className="h-3.5 w-3.5" />
                Reset
              </Button>
              <Button
                variant="primary"
                size="sm"
                onClick={() => setEditMode(false)}
              >
                <Check className="h-3.5 w-3.5" />
                Done
              </Button>
            </>
          ) : (
            <Button
              variant="secondary"
              size="sm"
              onClick={() => setEditMode(true)}
              title="Customize homepage widgets"
            >
              <Pencil className="h-3.5 w-3.5" />
              Edit
              {hiddenCount > 0 && (
                <span className="rounded-full bg-[var(--bg-surface)] px-1.5 py-0.2 font-mono text-[10px] text-[var(--text-muted)]">
                  {layout.length}/{ALL_WIDGET_IDS.length}
                </span>
              )}
            </Button>
          )}
        </div>
      </div>

      {/* Modular Widget Grid */}
      {layout.length === 0 ? (
        <EmptyState
          icon={<LayoutGrid className="h-7 w-7" />}
          title="No widgets on your homepage"
          description="All built-in dashboard widgets are currently hidden. Add widgets back or restore the default layout."
          action={
            <div className="flex flex-wrap items-center justify-center gap-2">
              <Button variant="primary" size="sm" onClick={() => setAddModalOpen(true)}>
                <Plus className="h-3.5 w-3.5" />
                Add widget
              </Button>
              <Button variant="secondary" size="sm" onClick={resetLayout}>
                <RotateCcw className="h-3.5 w-3.5" />
                Reset default
              </Button>
            </div>
          }
        />
      ) : (
        <div className="grid grid-cols-1 items-stretch gap-4 lg:grid-cols-12">
          {layout.map((item, idx) => (
            <WidgetFrame
              key={item.id}
              definition={WIDGET_DEFINITIONS[item.id]}
              span={item.span}
              editMode={editMode}
              isFirst={idx === 0}
              isLast={idx === layout.length - 1}
              isDragging={draggedId === item.id}
              isDragOver={dragOverId === item.id && draggedId !== item.id}
              onDragStart={() => setDraggedId(item.id)}
              onDragOver={(e) => {
                e.preventDefault();
                if (draggedId && draggedId !== item.id) {
                  setDragOverId(item.id);
                }
              }}
              onDrop={(e) => handleDropOn(item.id, e)}
              onDragEnd={() => {
                setDraggedId(null);
                setDragOverId(null);
              }}
              onMoveUp={() => moveWidget(idx, -1)}
              onMoveDown={() => moveWidget(idx, 1)}
              onToggleSpan={() => toggleWidgetSpan(item.id)}
              onRemove={() => removeWidget(item.id)}
            >
              {renderWidgetContent(item.id)}
            </WidgetFrame>
          ))}
        </div>
      )}

      {/* Add / Toggle Built-in Widgets Modal */}
      <AddWidgetModal
        open={addModalOpen}
        layout={layout}
        onClose={() => setAddModalOpen(false)}
        onAddWidget={addWidget}
        onRemoveWidget={removeWidget}
      />

      {/* Slide-over inspection for clicked Recent Request row */}
      <SlideOverDrawer
        open={!!selectedLog}
        title={selectedLog ? `Completed Request #${selectedLog.id}` : ""}
        subtitle={selectedLog?.request_id}
        onClose={() => setSelectedLog(null)}
      >
        {selectedLog && <LogDiagnosticContent log={selectedLog} />}
      </SlideOverDrawer>
    </div>
  );
});
