import { Check, EyeOff, Plus } from "lucide-react";
import { Button, Modal } from "../components/UiPrimitives";
import {
  ALL_WIDGET_IDS,
  WIDGET_DEFINITIONS,
  type WidgetId,
  type WidgetLayoutItem,
} from "./registry";

export function AddWidgetModal({
  open,
  layout,
  onClose,
  onAddWidget,
  onRemoveWidget,
}: {
  open: boolean;
  layout: WidgetLayoutItem[];
  onClose: () => void;
  onAddWidget: (id: WidgetId) => void;
  onRemoveWidget: (id: WidgetId) => void;
}) {
  const activeIds = new Set(layout.map((item) => item.id));

  return (
    <Modal
      open={open}
      title="Customize Homepage Widgets"
      subtitle="Add hidden built-in widgets or toggle which cards appear on your dashboard."
      maxWidth="max-w-xl"
      onClose={onClose}
    >
      <div className="space-y-2.5">
        {ALL_WIDGET_IDS.map((id) => {
          const def = WIDGET_DEFINITIONS[id];
          const isVisible = activeIds.has(id);
          return (
            <div
              key={id}
              className="flex items-center justify-between gap-3 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 px-4 py-3"
            >
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm font-semibold text-[var(--text-primary)]">
                    {def.title}
                  </span>
                  <span className="rounded bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-muted)]">
                    {def.defaultSpan === 6 ? "Half" : "Full"}
                  </span>
                  {isVisible && (
                    <span className="inline-flex items-center gap-1 rounded-full bg-[var(--success-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--success)]">
                      <Check className="h-3 w-3" />
                      Visible
                    </span>
                  )}
                </div>
                <p className="mt-0.5 text-xs text-[var(--text-muted)]">{def.description}</p>
              </div>

              <div className="shrink-0">
                {isVisible ? (
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => onRemoveWidget(id)}
                  >
                    <EyeOff className="h-3.5 w-3.5" />
                    Hide
                  </Button>
                ) : (
                  <Button
                    variant="primary"
                    size="sm"
                    onClick={() => onAddWidget(id)}
                  >
                    <Plus className="h-3.5 w-3.5" />
                    Add
                  </Button>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </Modal>
  );
}
