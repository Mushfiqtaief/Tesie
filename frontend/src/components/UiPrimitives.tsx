import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import { useLiveClock } from "../hooks/useLiveClock";
import { formatCompactNumber, formatCountdown } from "../utils/format";

let activeBodyScrollLocks = 0;
let previousBodyOverflow = "";
let previousHtmlOverflow = "";

function useBodyScrollLockAndEscape(open: boolean, onClose: () => void) {
  useEffect(() => {
    if (!open || typeof document === "undefined") return;

    if (activeBodyScrollLocks === 0) {
      previousBodyOverflow = document.body.style.overflow;
      previousHtmlOverflow = document.documentElement.style.overflow;
      document.body.style.overflow = "hidden";
      document.documentElement.style.overflow = "hidden";
    }
    activeBodyScrollLocks += 1;

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onClose();
      }
    };

    const handleWheel = (e: WheelEvent) => {
      const target = e.target instanceof Element ? e.target : null;
      const scrollBox = target?.closest<HTMLElement>('[data-tesie-scroll-allow="true"]');
      if (!scrollBox) {
        e.preventDefault();
        return;
      }
      const { scrollTop, scrollHeight, clientHeight } = scrollBox;
      const canScrollUp = scrollTop > 0;
      const canScrollDown = scrollTop + clientHeight < scrollHeight - 1;
      if (
        scrollHeight <= clientHeight ||
        (e.deltaY < 0 && !canScrollUp) ||
        (e.deltaY > 0 && !canScrollDown)
      ) {
        e.preventDefault();
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("wheel", handleWheel, { passive: false });

    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("wheel", handleWheel);
      activeBodyScrollLocks = Math.max(0, activeBodyScrollLocks - 1);
      if (activeBodyScrollLocks === 0) {
        document.body.style.overflow = previousBodyOverflow;
        document.documentElement.style.overflow = previousHtmlOverflow;
      }
    };
  }, [open, onClose]);
}

export function Card({
  title,
  subtitle,
  actions,
  children,
  className = "",
  bodyClassName = "",
  noPadding = false,
}: {
  title?: string;
  subtitle?: string;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
  bodyClassName?: string;
  noPadding?: boolean;
}) {
  const hasHeader = Boolean(title || actions);
  const bodyPadClass = noPadding
    ? ""
    : hasHeader
      ? "tr-card-body-padded px-5 pt-3 pb-5 sm:px-6 sm:pb-6"
      : "tr-card-body-padded p-5 sm:p-6";

  return (
    <section
      className={`tr-card tr-surface-card flex min-w-0 flex-col overflow-hidden rounded-2xl ${className}`}
    >
      {hasHeader && (
        <header
          className={`tr-card-header flex flex-wrap items-center justify-between gap-3 px-5 pt-4 ${noPadding ? "pb-3" : "pb-1"}`}
        >
          <div className="min-w-0">
            {title && (
              <h2 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                {title}
              </h2>
            )}
            {subtitle && (
              <p className="mt-0.5 text-[13px] text-[var(--text-muted)]">{subtitle}</p>
            )}
          </div>
          {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
        </header>
      )}
      <div className={`min-w-0 flex-1 ${bodyPadClass} ${bodyClassName}`.trim()}>
        {children}
      </div>
    </section>
  );
}

type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";
type ButtonSize = "sm" | "md";

export function Button({
  variant = "secondary",
  size = "sm",
  className = "",
  children,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: ButtonVariant;
  size?: ButtonSize;
}) {
  const base =
    "inline-flex items-center justify-center gap-1.5 rounded-lg font-medium transition-[transform,background-color,border-color,color,opacity] duration-150 [transition-timing-function:var(--ease-out)] active:scale-[0.97] disabled:opacity-45";
  const sizes: Record<ButtonSize, string> = {
    sm: "px-3 py-1.5 text-[13px]",
    md: "px-4 py-2 text-sm",
  };
  const variants: Record<ButtonVariant, string> = {
    primary:
      "bg-[var(--accent)] text-[var(--accent-fg)] hover:bg-[var(--accent-hover)] border border-transparent",
    secondary:
      "border border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]",
    ghost:
      "border border-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]",
    danger:
      "border border-[color-mix(in_srgb,var(--danger)_30%,transparent)] bg-[var(--danger-soft)] text-[var(--danger)] hover:brightness-110",
  };

  return (
    <button
      type={props.type ?? "button"}
      className={`${base} ${sizes[size]} ${variants[variant]} ${className}`}
      {...props}
    >
      {children}
    </button>
  );
}

export interface SegmentedOption<T extends string> {
  value: T;
  label: ReactNode;
  icon?: ReactNode;
  badge?: ReactNode;
  disabled?: boolean;
  title?: string;
}

export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  size = "md",
  surface = "elevated",
  wrap = false,
  ariaLabel,
  className = "",
}: {
  options: Array<SegmentedOption<T>>;
  value: T;
  onChange: (value: T) => void;
  size?: "xs" | "sm" | "md";
  surface?: "elevated" | "surface";
  wrap?: boolean;
  ariaLabel?: string;
  className?: string;
}) {
  const pad =
    size === "xs"
      ? "px-2.5 py-1 text-xs"
      : size === "sm"
        ? "px-3 py-1.5 text-[12.5px]"
        : "px-3.5 py-2 text-sm";
  const trackBg = surface === "surface" ? "bg-[var(--bg-surface)]" : "bg-[var(--bg-elevated)]";

  const containerRef = useRef<HTMLDivElement | null>(null);
  const itemRefs = useRef<Map<T, HTMLButtonElement | null>>(new Map());
  const [clip, setClip] = useState<string | null>(null);
  const [ready, setReady] = useState(false);

  const measureClip = useCallback(() => {
    const container = containerRef.current;
    const activeBtn = itemRefs.current.get(value);
    if (!container || !activeBtn) return;

    const totalW = container.clientWidth;
    const totalH = container.clientHeight;
    if (totalW <= 0 || totalH <= 0) return;

    const left = activeBtn.offsetLeft;
    const top = activeBtn.offsetTop;
    const right = Math.max(0, totalW - (left + activeBtn.offsetWidth));
    const bottom = Math.max(0, totalH - (top + activeBtn.offsetHeight));

    setClip(`inset(${top}px ${right}px ${bottom}px ${left}px round 9999px)`);
  }, [value]);

  const optionValuesKey = options.map((o) => o.value).join("\0");

  useLayoutEffect(() => {
    measureClip();

    let rafId: number | undefined;
    if (!ready) {
      rafId = window.requestAnimationFrame(() => setReady(true));
    }

    const ro =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(() => measureClip()) : null;
    if (ro) {
      if (containerRef.current) ro.observe(containerRef.current);
      const activeBtn = itemRefs.current.get(value);
      if (activeBtn) ro.observe(activeBtn);
    }

    return () => {
      if (rafId !== undefined) window.cancelAnimationFrame(rafId);
      ro?.disconnect();
    };
  }, [measureClip, optionValuesKey, ready, value]);

  const renderBadge = (badge: ReactNode, activeOverlay: boolean) => {
    if (badge === undefined || badge === null) return null;
    if (typeof badge === "string" || typeof badge === "number") {
      return (
        <span
          className={`font-mono text-[11px] tabular-nums ${
            activeOverlay ? "opacity-75" : "text-[var(--text-muted)]"
          }`}
        >
          {badge}
        </span>
      );
    }
    return badge;
  };

  return (
    <div
      ref={containerRef}
      role="tablist"
      aria-label={ariaLabel}
      className={`relative inline-flex ${wrap ? "flex-wrap " : ""}items-center gap-1 rounded-full ${trackBg} p-1 ${className}`.trim()}
    >
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            ref={(el) => {
              itemRefs.current.set(opt.value, el);
            }}
            type="button"
            role="tab"
            aria-selected={active}
            disabled={opt.disabled}
            title={opt.title}
            onClick={() => onChange(opt.value)}
            className={`tr-seg-btn inline-flex items-center gap-1.5 ${pad} rounded-full font-medium whitespace-nowrap transition-[color,background-color,transform] duration-150 [transition-timing-function:var(--ease-out)] active:scale-[0.97] disabled:opacity-45 ${
              active && !clip
                ? "bg-[var(--text-primary)] text-[var(--bg-canvas)] shadow-2xs"
                : "text-[var(--text-secondary)]"
            }`}
          >
            {opt.icon}
            <span>{opt.label}</span>
            {renderBadge(opt.badge, false)}
          </button>
        );
      })}

      {/* GPU-composited sliding active indicator using clip-path active copy */}
      {clip && (
        <div
          aria-hidden="true"
          className={`tr-seg-active-layer ${ready ? "tr-seg-ready" : ""} pointer-events-none select-none absolute inset-0 flex ${wrap ? "flex-wrap " : ""}items-center gap-1 rounded-full bg-[var(--text-primary)] p-1 text-[var(--bg-canvas)] shadow-2xs`}
          style={{ clipPath: clip }}
        >
          {options.map((opt) => (
            <span
              key={opt.value}
              className={`inline-flex items-center gap-1.5 ${pad} rounded-full font-medium whitespace-nowrap ${
                opt.disabled ? "opacity-45" : ""
              }`}
            >
              {opt.icon}
              <span>{opt.label}</span>
              {renderBadge(opt.badge, true)}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

export function SwitchPanel({
  transitionKey,
  className = "",
  children,
}: {
  transitionKey: string | number;
  className?: string;
  children: ReactNode;
}) {
  const panelRef = useRef<HTMLDivElement | null>(null);
  const lastKeyRef = useRef<string | number>(transitionKey);

  useLayoutEffect(() => {
    if (lastKeyRef.current === transitionKey) return;
    lastKeyRef.current = transitionKey;

    const el = panelRef.current;
    if (!el || typeof el.animate !== "function") return;
    const reduced =
      typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

    for (const anim of el.getAnimations()) {
      anim.cancel();
    }

    el.animate(
      reduced
        ? [{ opacity: 0.01 }, { opacity: 1 }]
        : [
            { opacity: 0.01, transform: "translateY(4px) scale(0.994)" },
            { opacity: 1, transform: "translateY(0) scale(1)" },
          ],
      {
        duration: reduced ? 120 : 180,
        easing: reduced ? "ease" : "cubic-bezier(0.23, 1, 0.32, 1)",
        fill: "none",
      },
    );
  }, [transitionKey]);

  return (
    <div ref={panelRef} className={className}>
      {children}
    </div>
  );
}

export function StatusPill({
  tone,
  dot = false,
  pulse = false,
  children,
}: {
  tone: "success" | "warning" | "danger" | "accent" | "neutral";
  dot?: boolean;
  pulse?: boolean;
  children: ReactNode;
}) {
  const styles: Record<string, string> = {
    success: "bg-[var(--success-soft)] text-[var(--success)]",
    warning: "bg-[var(--warning-soft)] text-[var(--warning)]",
    danger: "bg-[var(--danger-soft)] text-[var(--danger)]",
    accent: "bg-[var(--accent-soft)] text-[var(--accent)]",
    neutral: "bg-[var(--bg-elevated)] text-[var(--text-secondary)]",
  };
  const dotColors: Record<string, string> = {
    success: "bg-[var(--success)]",
    warning: "bg-[var(--warning)]",
    danger: "bg-[var(--danger)]",
    accent: "bg-[var(--accent)]",
    neutral: "bg-[var(--text-muted)]",
  };

  return (
    <span
      className={`inline-flex items-center gap-1.5 whitespace-nowrap rounded-full px-2.5 py-0.5 text-xs font-medium tabular-nums ${styles[tone]}`}
    >
      {dot && (
        <span
          className={`h-1.5 w-1.5 rounded-full ${dotColors[tone]} ${pulse ? "animate-pulse" : ""}`}
        />
      )}
      {children}
    </span>
  );
}

export const LiveCountdown = memo(function LiveCountdown({
  targetMs,
  fallbackNowMs,
  fallback = "",
}: {
  targetMs: number | null | undefined;
  fallbackNowMs?: number;
  fallback?: string;
}) {
  const initialNow = fallbackNowMs ?? Date.now();
  const shouldTick =
    typeof targetMs === "number" && targetMs > initialNow && targetMs - initialNow < 95_000;
  const tickNow = useLiveClock(1000, shouldTick);
  if (typeof targetMs !== "number" || targetMs <= 0) {
    return <>{fallback}</>;
  }
  const effectiveNow = shouldTick ? tickNow : initialNow;
  if (targetMs <= effectiveNow) {
    return <>{fallback}</>;
  }
  return <>{formatCountdown(targetMs, effectiveNow)}</>;
});

export function QuotaStatusBadge({
  status,
  cooldownUntil,
  nowMs,
}: {
  status: "active" | "cooldown" | null | undefined;
  cooldownUntil: number | null | undefined;
  nowMs: number;
}) {
  const cooling = status === "cooldown" && !!cooldownUntil && cooldownUntil > nowMs;
  if (cooling) {
    return (
      <StatusPill tone="warning" dot pulse>
        Cooldown (<LiveCountdown targetMs={cooldownUntil} fallbackNowMs={nowMs} />)
      </StatusPill>
    );
  }
  return (
    <StatusPill tone="success" dot>
      Active
    </StatusPill>
  );
}

export function MeterBar({
  label,
  used,
  limit,
  tone = "accent",
}: {
  label: string;
  used: number;
  limit: number | null | undefined;
  tone?: "accent" | "success" | "cache" | "warning";
}) {
  const hasCap = limit !== null && limit !== undefined && limit > 0;
  const pct = hasCap ? Math.min(100, Math.round((used / limit) * 100)) : 0;

  let fillVar = "var(--accent)";
  if (pct >= 90) fillVar = "var(--danger)";
  else if (pct >= 75) fillVar = "var(--warning)";
  else if (tone === "success") fillVar = "var(--success)";
  else if (tone === "cache") fillVar = "var(--token-cache)";
  else if (tone === "warning") fillVar = "var(--warning)";

  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-[11px] tabular-nums">
        <span className="text-[var(--text-muted)]">{label}</span>
        <span className="font-mono font-medium text-[var(--text-secondary)]">
          {formatCompactNumber(used)}
          {hasCap ? ` / ${formatCompactNumber(limit)}` : " / unlimited"}
        </span>
      </div>
      <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-elevated)]">
        <div
          className="h-full w-full origin-left rounded-full transition-transform duration-300 [transition-timing-function:var(--ease-out)]"
          style={{
            backgroundColor: fillVar,
            transform: `scaleX(${hasCap ? pct / 100 : used > 0 ? 0.18 : 0})`,
            opacity: hasCap ? 1 : 0.45,
          }}
        />
      </div>
    </div>
  );
}

export function Modal({
  open,
  title,
  subtitle,
  onClose,
  children,
  maxWidth = "max-w-lg",
}: {
  open: boolean;
  title: string;
  subtitle?: string;
  onClose: () => void;
  children: ReactNode;
  maxWidth?: string;
}) {
  useBodyScrollLockAndEscape(open, onClose);
  if (!open || typeof document === "undefined") return null;

  return createPortal(
    <div
      className="fixed inset-0 z-[100] flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        className={`animate-modal-in flex max-h-[calc(100vh-2rem)] w-full flex-col ${maxWidth} rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] shadow-[var(--shadow-float)]`}
      >
        <div className="flex shrink-0 items-start justify-between gap-3 border-b border-[var(--border-subtle)] px-5 py-3.5">
          <div className="min-w-0">
            <h3 className="text-sm font-semibold text-[var(--text-primary)]">{title}</h3>
            {subtitle && (
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">{subtitle}</p>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close modal"
            className="rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
        <div data-tesie-scroll-allow="true" className="min-h-0 overflow-y-auto overscroll-contain p-5">
          {children}
        </div>
      </div>
    </div>,
    document.body,
  );
}

export function SlideOverDrawer({
  open,
  title,
  subtitle,
  onClose,
  children,
}: {
  open: boolean;
  title: string;
  subtitle?: string;
  onClose: () => void;
  children: ReactNode;
}) {
  useBodyScrollLockAndEscape(open, onClose);
  if (!open || typeof document === "undefined") return null;

  return createPortal(
    <div
      className="fixed inset-0 z-[100] flex justify-end bg-black/45 backdrop-blur-[1px]"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <aside
        role="dialog"
        aria-modal="true"
        className="animate-drawer-in flex h-full w-full max-w-xl flex-col border-l border-[var(--border-strong)] bg-[var(--bg-surface)] shadow-[var(--shadow-float)]"
      >
        <header className="flex shrink-0 items-start justify-between gap-3 border-b border-[var(--border-subtle)] px-5 py-4">
          <div className="min-w-0">
            <h3 className="text-sm font-semibold text-[var(--text-primary)]">{title}</h3>
            {subtitle && (
              <p className="mt-0.5 truncate font-mono text-xs text-[var(--text-muted)]">
                {subtitle}
              </p>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close drawer"
            className="rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            <X className="h-4 w-4" />
          </button>
        </header>
        <div data-tesie-scroll-allow="true" className="flex-1 overflow-y-auto overscroll-contain p-5">
          {children}
        </div>
      </aside>
    </div>,
    document.body,
  );
}

export function EmptyState({
  icon,
  title,
  description,
  action,
}: {
  icon?: ReactNode;
  title: string;
  description: string;
  action?: ReactNode;
}) {
  return (
    <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-[var(--border-strong)] bg-[var(--bg-elevated)] px-6 py-10 text-center">
      {icon && <div className="mb-2.5 text-[var(--text-muted)]">{icon}</div>}
      <p className="text-sm font-medium text-[var(--text-primary)]">{title}</p>
      <p className="mt-1 max-w-md text-xs text-[var(--text-muted)]">{description}</p>
      {action && <div className="mt-4">{action}</div>}
    </div>
  );
}

export const INPUT_CLASS =
  "w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3.5 py-2 text-[13px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none";

export function ToggleSwitch({
  checked,
  disabled = false,
  onChange,
  ariaLabel,
  title,
  label,
}: {
  checked: boolean;
  disabled?: boolean;
  onChange: (next: boolean) => void;
  ariaLabel: string;
  title?: string;
  label?: string;
}) {
  return (
    <label
      title={title}
      onClick={(e) => e.stopPropagation()}
      className={`inline-flex shrink-0 items-center gap-2 select-none ${
        disabled ? "cursor-not-allowed opacity-55" : "cursor-pointer"
      }`}
    >
      {label && (
        <span className="text-xs font-medium text-[var(--text-secondary)]">{label}</span>
      )}
      <span className="relative inline-flex h-5 w-9 shrink-0 items-center">
        <input
          type="checkbox"
          role="switch"
          {...({ switch: "" } as Record<string, unknown>)}
          checked={checked}
          disabled={disabled}
          aria-label={ariaLabel}
          onChange={(e) => onChange(e.target.checked)}
          className="peer sr-only"
        />
        <span
          aria-hidden="true"
          className="h-5 w-9 rounded-full border border-transparent bg-[var(--border-strong)] transition-colors duration-150 peer-checked:bg-[var(--accent)] peer-focus-visible:outline peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-[var(--accent)]"
        />
        <span
          aria-hidden="true"
          className="pointer-events-none absolute left-0.5 top-0.5 h-4 w-4 rounded-full bg-white shadow-xs transition-transform duration-150 peer-checked:translate-x-4"
        />
      </span>
    </label>
  );
}
