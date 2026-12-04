import { useEffect, useState } from "react";
import { RotateCcw, Save } from "lucide-react";
import { api } from "../api";
import type { ModelOverride, OpenAiModelEntry } from "../types";
import { getModelCapabilities, getModelLimits } from "../utils/modelCapabilities";
import { Button, INPUT_CLASS, Modal, ToggleSwitch } from "./UiPrimitives";

const CONTEXT_PRESETS = [
  { label: "32k", value: 32768 },
  { label: "64k", value: 64000 },
  { label: "128k", value: 131072 },
  { label: "200k", value: 200000 },
  { label: "338k", value: 338000 },
  { label: "1M", value: 1048576 },
];

const OUTPUT_PRESETS = [
  { label: "8k", value: 8192 },
  { label: "16k", value: 16384 },
  { label: "32k", value: 32000 },
  { label: "64k", value: 65536 },
  { label: "128k", value: 131072 },
  { label: "256k", value: 262144 },
];

export function ModelOverrideModal({
  open,
  providerId,
  providerName,
  modelSpec,
  modelEntry,
  existingOverride,
  onClose,
  onSaved,
}: {
  open: boolean;
  providerId: string;
  providerName: string;
  modelSpec: string | null;
  modelEntry?: OpenAiModelEntry;
  existingOverride?: ModelOverride;
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const [displayName, setDisplayName] = useState("");
  const [contextLength, setContextLength] = useState("");
  const [maxInputTokens, setMaxInputTokens] = useState("");
  const [maxOutputTokens, setMaxOutputTokens] = useState("");
  const [vision, setVision] = useState(false);
  const [reasoning, setReasoning] = useState(false);
  const [audio, setAudio] = useState(false);
  const [toolCall, setToolCall] = useState(true);
  const [saving, setSaving] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const hasOverride = Boolean(existingOverride || modelEntry?.is_overridden);

  useEffect(() => {
    if (!open || !modelSpec) return;
    setError(null);

    const effectiveCaps = getModelCapabilities(modelSpec, modelEntry);
    const effectiveLimits = getModelLimits(modelSpec, modelEntry);

    setDisplayName(
      existingOverride?.display_name ?? modelEntry?.display_name ?? "",
    );
    const ctx =
      existingOverride?.context_length ??
      effectiveLimits?.context ??
      modelEntry?.context_length ??
      modelEntry?.limit?.context;
    const inp =
      existingOverride?.max_input_tokens ??
      effectiveLimits?.input ??
      modelEntry?.limit?.input;
    const out =
      existingOverride?.max_output_tokens ??
      effectiveLimits?.output ??
      modelEntry?.max_output_tokens ??
      modelEntry?.limit?.output;

    setContextLength(ctx ? String(ctx) : "");
    setMaxInputTokens(inp ? String(inp) : "");
    setMaxOutputTokens(out ? String(out) : "");
    setVision(existingOverride?.vision ?? effectiveCaps.hasVision);
    setReasoning(existingOverride?.reasoning ?? effectiveCaps.hasThinking);
    setAudio(existingOverride?.audio ?? effectiveCaps.hasAudio);
    setToolCall(existingOverride?.tool_call ?? effectiveCaps.hasTools);
  }, [open, modelSpec, modelEntry, existingOverride]);

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!modelSpec) return;

    const parseOptionalInt = (raw: string): number | null => {
      const t = raw.trim();
      if (!t) return null;
      const n = Number(t);
      if (!Number.isFinite(n) || n <= 0) {
        throw new Error(`Invalid positive integer value: "${t}"`);
      }
      return Math.round(n);
    };

    setError(null);
    setSaving(true);
    try {
      const ctxVal = parseOptionalInt(contextLength);
      const inVal = parseOptionalInt(maxInputTokens);
      const outVal = parseOptionalInt(maxOutputTokens);

      await api.upsertProviderModelOverride(providerId, {
        model_id: modelSpec,
        display_name: displayName.trim() || null,
        context_length: ctxVal,
        max_input_tokens: inVal,
        max_output_tokens: outVal,
        vision,
        reasoning,
        audio,
        tool_call: toolCall,
      });
      await onSaved();
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to save model override");
    } finally {
      setSaving(false);
    }
  }

  async function handleResetToDefault() {
    if (!modelSpec) return;
    setError(null);
    setResetting(true);
    try {
      await api.deleteProviderModelOverride(providerId, modelSpec);
      await onSaved();
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to reset model override");
    } finally {
      setResetting(false);
    }
  }

  return (
    <Modal
      open={open}
      title="Edit Model Attributes"
      subtitle={modelSpec ? `${providerName} · ${modelSpec}` : providerName}
      maxWidth="max-w-lg"
      onClose={onClose}
    >
      <form onSubmit={handleSubmit} className="space-y-4">
        {error && (
          <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)]">
            {error}
          </div>
        )}

        <p className="text-xs text-[var(--text-muted)]">
          Changes apply only to <code className="font-mono text-[var(--text-primary)]">{modelSpec}</code> and override built-in or upstream defaults across{" "}
          <code className="font-mono">/v1/models</code>, CLI Tools, and the Providers UI.
        </p>

        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
            Context Window (tokens)
          </label>
          <input
            type="number"
            min={1}
            step={1}
            placeholder="e.g. 338000"
            value={contextLength}
            onChange={(e) => setContextLength(e.target.value)}
            className={`${INPUT_CLASS} font-mono`}
          />
          <div className="mt-1.5 flex flex-wrap gap-1.5">
            {CONTEXT_PRESETS.map((p) => (
              <button
                key={p.label}
                type="button"
                onClick={() => setContextLength(String(p.value))}
                className={`rounded-md border px-2 py-0.5 font-mono text-[11px] transition-colors ${
                  Number(contextLength) === p.value
                    ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                }`}
              >
                {p.label}
              </button>
            ))}
          </div>
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Max Output Tokens
            </label>
            <input
              type="number"
              min={1}
              step={1}
              placeholder="e.g. 32000"
              value={maxOutputTokens}
              onChange={(e) => setMaxOutputTokens(e.target.value)}
              className={`${INPUT_CLASS} font-mono`}
            />
            <div className="mt-1.5 flex flex-wrap gap-1">
              {OUTPUT_PRESETS.map((p) => (
                <button
                  key={p.label}
                  type="button"
                  onClick={() => setMaxOutputTokens(String(p.value))}
                  className={`rounded-md border px-1.5 py-0.5 font-mono text-[10.5px] transition-colors ${
                    Number(maxOutputTokens) === p.value
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {p.label}
                </button>
              ))}
            </div>
          </div>

          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Max Input Tokens (optional)
            </label>
            <input
              type="number"
              min={1}
              step={1}
              placeholder="Same as context if empty"
              value={maxInputTokens}
              onChange={(e) => setMaxInputTokens(e.target.value)}
              className={`${INPUT_CLASS} font-mono`}
            />
          </div>
        </div>

        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
            Display Name (optional)
          </label>
          <input
            type="text"
            placeholder="Keep default display name"
            value={displayName}
            onChange={(e) => setDisplayName(e.target.value)}
            className={INPUT_CLASS}
          />
        </div>

        <div className="space-y-2.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 p-3.5">
          <div className="text-xs font-semibold text-[var(--text-primary)]">
            Capabilities
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div className="flex items-center justify-between rounded-lg bg-[var(--bg-surface)] px-3 py-2">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                Vision / Images
              </span>
              <ToggleSwitch
                checked={vision}
                onChange={setVision}
                ariaLabel="Toggle Vision capability"
              />
            </div>

            <div className="flex items-center justify-between rounded-lg bg-[var(--bg-surface)] px-3 py-2">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                Thinking / Reasoning
              </span>
              <ToggleSwitch
                checked={reasoning}
                onChange={setReasoning}
                ariaLabel="Toggle Thinking capability"
              />
            </div>

            <div className="flex items-center justify-between rounded-lg bg-[var(--bg-surface)] px-3 py-2">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                Audio Input
              </span>
              <ToggleSwitch
                checked={audio}
                onChange={setAudio}
                ariaLabel="Toggle Audio capability"
              />
            </div>

            <div className="flex items-center justify-between rounded-lg bg-[var(--bg-surface)] px-3 py-2">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                Tool Calling
              </span>
              <ToggleSwitch
                checked={toolCall}
                onChange={setToolCall}
                ariaLabel="Toggle Tool Calling capability"
              />
            </div>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
          <div>
            {hasOverride && (
              <Button
                type="button"
                variant="danger"
                size="md"
                disabled={saving || resetting}
                onClick={() => void handleResetToDefault()}
              >
                <RotateCcw className="h-3.5 w-3.5" />
                {resetting ? "Resetting…" : "Reset to Default"}
              </Button>
            )}
          </div>

          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="secondary"
              size="md"
              disabled={saving || resetting}
              onClick={onClose}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              variant="primary"
              size="md"
              disabled={saving || resetting}
            >
              <Save className="h-3.5 w-3.5" />
              {saving ? "Saving…" : "Save Override"}
            </Button>
          </div>
        </div>
      </form>
    </Modal>
  );
}
