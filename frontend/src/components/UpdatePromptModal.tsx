import { useState } from "react";
import { ArrowUpCircle, CheckCircle2, ExternalLink, Loader2, Sparkles } from "lucide-react";
import { api } from "../api";
import type { UpdateCheckResponse } from "../types";
import {
  dismissUpdatePromptForToday,
  waitForGatewayAfterUpdate,
} from "../utils/updatePrompt";
import { Button, Modal, StatusPill } from "./UiPrimitives";

function formatArchiveSize(bytes?: number | null): string | null {
  if (!bytes || bytes <= 0) return null;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function UpdatePromptModal({
  info,
  onClose,
  onNotify,
}: {
  info: UpdateCheckResponse | null;
  onClose: () => void;
  onNotify: (msg: string, isError?: boolean) => void;
}) {
  const [updating, setUpdating] = useState(false);
  const [phaseText, setPhaseText] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  if (!info) return null;

  const sizeLabel = formatArchiveSize(info.asset_size_bytes);
  const canAutoUpdate = info.can_auto_update !== false;

  function handleDismissToday() {
    if (updating || !info) return;
    dismissUpdatePromptForToday(info.latest_version);
    setErrorMsg(null);
    setPhaseText(null);
    onClose();
  }

  async function handleUpdateNow() {
    if (!info) return;
    setUpdating(true);
    setErrorMsg(null);
    setPhaseText(
      `Downloading & verifying v${info.latest_version}${info.asset_name ? ` (${info.asset_name})` : ""}…`,
    );

    try {
      const res = await api.applyUpdate();
      if (res.status === "error") {
        setErrorMsg(res.message || "Update failed.");
        setPhaseText(null);
        setUpdating(false);
        return;
      }

      if (res.restarting) {
        setPhaseText(`Restarting Tesie to apply v${info.latest_version}…`);
        const check = await waitForGatewayAfterUpdate(res.target_version || info.latest_version);
        if (check.online) {
          onNotify(`Updated Tesie to v${check.version || info.latest_version}`);
          window.location.reload();
          return;
        }
        setPhaseText("Update applied, waiting for Tesie to finish restarting…");
        window.location.reload();
        return;
      }

      onNotify(res.message || "Tesie updated.");
      setUpdating(false);
      onClose();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to apply update.");
      setPhaseText(null);
      setUpdating(false);
    }
  }

  return (
    <Modal
      open={Boolean(info)}
      title="Update Available"
      subtitle={`A newer Tesie release is ready (${info.release_name || `v${info.latest_version}`})`}
      maxWidth="max-w-lg"
      onClose={handleDismissToday}
    >
      <div className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl bg-[var(--bg-elevated)]/70 px-4 py-3">
          <div className="flex items-center gap-2.5">
            <Sparkles className="h-4 w-4 shrink-0 text-[var(--accent)]" />
            <span className="font-mono text-xs text-[var(--text-secondary)]">
              v{info.current_version}
            </span>
            <span className="text-xs text-[var(--text-muted)]">&rarr;</span>
            <span className="font-mono text-xs font-semibold text-[var(--text-primary)]">
              v{info.latest_version}
            </span>
          </div>

          {info.asset_name ? (
            <StatusPill tone="accent">
              {info.asset_name}
              {sizeLabel ? ` · ${sizeLabel}` : ""}
            </StatusPill>
          ) : (
            <StatusPill tone="neutral">Prebuilt release</StatusPill>
          )}
        </div>

        {info.release_notes && (
          <div className="max-h-44 overflow-y-auto whitespace-pre-wrap rounded-xl bg-[var(--bg-elevated)]/55 px-4 py-3 font-mono text-[11px] leading-relaxed text-[var(--text-secondary)]">
            {info.release_notes}
          </div>
        )}

        {phaseText && (
          <div className="flex items-center gap-2.5 rounded-xl bg-[var(--accent-soft)]/35 px-4 py-3 text-xs text-[var(--text-primary)]">
            <Loader2 className="h-4 w-4 shrink-0 animate-spin text-[var(--accent)]" />
            <span>{phaseText}</span>
          </div>
        )}

        {errorMsg && (
          <div className="rounded-xl bg-[var(--danger-soft)] px-4 py-2.5 text-xs text-[var(--danger)]">
            {errorMsg}
          </div>
        )}

        <p className="flex items-center gap-2 text-[11.5px] text-[var(--text-muted)]">
          <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
          <span>
            Your database, proxies, accounts, and keys stay intact. You can also update anytime from
            Settings.
          </span>
        </p>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
          <a
            href={info.html_url}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            <span>Release notes</span>
            <ExternalLink className="h-3 w-3 opacity-70" />
          </a>

          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="secondary"
              size="sm"
              disabled={updating}
              onClick={handleDismissToday}
            >
              Not now
            </Button>
            {canAutoUpdate ? (
              <Button
                type="button"
                variant="primary"
                size="sm"
                disabled={updating}
                onClick={() => void handleUpdateNow()}
              >
                {updating ? (
                  <>
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    Updating…
                  </>
                ) : (
                  <>
                    <ArrowUpCircle className="h-3.5 w-3.5" />
                    Update Now
                  </>
                )}
              </Button>
            ) : (
              <a
                href={info.html_url}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[13px] font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)]"
              >
                <ExternalLink className="h-3.5 w-3.5" />
                Open Release
              </a>
            )}
          </div>
        </div>
      </div>
    </Modal>
  );
}
