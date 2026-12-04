import type { DragEvent, ReactNode } from "react";
import { ArrowDown, ArrowUp, Columns2, GripVertical, Maximize2, Trash2 } from "lucide-react";
import type { WidgetDefinition, WidgetSpan } from "./registry";

export function WidgetFrame({
  definition,
  span,
  editMode,
  isFirst,
  isLast,
  isDragging,
  isDragOver,
  onDragStart,
  onDragOver,
  onDrop,
  onDragEnd,
  onMoveUp,
  onMoveDown,
  onToggleSpan,
  onRemove,
  children,
}: {
  definition: WidgetDefinition;
  span: WidgetSpan;
  editMode: boolean;
  isFirst: boolean;
  isLast: boolean;
  isDragging: boolean;
  isDragOver: boolean;
  onDragStart: () => void;
  onDragOver: (e: DragEvent<HTMLDivElement>) => void;
  onDrop: (e: DragEvent<HTMLDivElement>) => void;
  onDragEnd: () => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onToggleSpan: () => void;
  onRemove: () => void;
  children: ReactNode;
}) {
  const spanClass = span === 6 ? "lg:col-span-6" : "lg:col-span-12";
  const canResize = definition.allowedSpans.length > 1;

  if (!editMode) {
    return <div className={`widget-slot @container flex h-full min-h-0 min-w-0 flex-col ${spanClass}`}>{children}</div>;
  }

  return (
    <div
      draggable
      onDragStart={onDragStart}
      onDragOver={onDragOver}
      onDrop={onDrop}
      onDragEnd={onDragEnd}
      className={`min-w-0 h-full ${spanClass} flex flex-col overflow-hidden rounded-2xl border transition-[border-color,opacity,box-shadow] duration-150 ${
        isDragOver
          ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/40"
          : "border-dashed border-[var(--border-strong)]"
      } ${isDragging ? "opacity-55" : ""}`}
    >
      {/* Edit Toolbar Header */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3.5 py-2">
        <div className="flex min-w-0 items-center gap-2 text-xs font-semibold text-[var(--text-primary)]">
          <GripVertical
            className="h-4 w-4 shrink-0 cursor-grab text-[var(--text-muted)]"
            aria-hidden="true"
          />
          <span className="truncate">{definition.title}</span>
          <span className="rounded bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] font-medium text-[var(--text-muted)]">
            {span === 6 ? "Half" : "Full"}
          </span>
        </div>

        <div className="flex items-center gap-1">
          {canResize && (
            <button
              type="button"
              onClick={onToggleSpan}
              title={span === 6 ? "Expand to full width" : "Shrink to half width"}
              aria-label={span === 6 ? "Expand to full width" : "Shrink to half width"}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] font-medium text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
            >
              {span === 6 ? (
                <>
                  <Maximize2 className="h-3 w-3" />
                  <span>Full</span>
                </>
              ) : (
                <>
                  <Columns2 className="h-3 w-3" />
                  <span>Half</span>
                </>
              )}
            </button>
          )}

          <button
            type="button"
            disabled={isFirst}
            onClick={onMoveUp}
            title="Move widget up"
            aria-label={`Move ${definition.title} up`}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1 text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] disabled:opacity-35"
          >
            <ArrowUp className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            disabled={isLast}
            onClick={onMoveDown}
            title="Move widget down"
            aria-label={`Move ${definition.title} down`}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1 text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] disabled:opacity-35"
          >
            <ArrowDown className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            onClick={onRemove}
            title={`Hide ${definition.title} from homepage`}
            aria-label={`Hide ${definition.title}`}
            className="rounded-md border border-[color-mix(in_srgb,var(--danger)_30%,transparent)] bg-[var(--danger-soft)] p-1 text-[var(--danger)] transition-colors hover:brightness-110"
          >
            <Trash2 className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* Widget Content */}
      <div className="widget-slot @container flex min-h-0 min-w-0 flex-1 flex-col">{children}</div>
    </div>
  );
}
