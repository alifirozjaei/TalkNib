import { DownloadMeter } from "./DownloadMeter";
import { baseLanguage, LanguagePicker } from "./LanguagePicker";
import { additionalBytes, useTranslationPlan } from "./TranslationSetup";
import { useMemo, useState } from "react";
import {
  Check,
  Clipboard,
  FolderOpen,
  LoaderCircle,
  Mic,
  RefreshCw,
  Save,
  ShieldCheck,
  Sparkles,
  X,
} from "lucide-react";
import { errorMessage, microphoneAccess, requestPermissions, updateSettings } from "../api";
import type { AppSnapshot, DeviceView, RecognitionMode, SettingsSnapshot } from "../types";
import { Badge, Button, Card, Field, Toggle, cx, formatBytes, inputClass, selectClass } from "../ui";

interface Props {
  initialCategory: string;
  translationProgress?: import("../types").DownloadProgress;
  snapshot: AppSnapshot;
  devices: DeviceView[];
  devicesError: string | null;
  refreshDevices: () => void;
  onNotice: (message: string | null) => void;
}

interface Draft {
  language: string;
  translationTarget: string;
  inputDevice: string;
  injectionMethod: "auto" | "native" | "clipboard";
  restoreClipboard: boolean;
  pasteSettleMs: number;
  recognitionMode: RecognitionMode;
  showWidget: boolean;
}

function fromSettings(settings: SettingsSnapshot): Draft {
  return {
    language: settings.language ?? "",
    translationTarget: settings.translationTarget ?? "",
    inputDevice: settings.inputDevice ?? "",
    injectionMethod: settings.injectionMethod,
    restoreClipboard: settings.restoreClipboard,
    pasteSettleMs: settings.pasteSettleMs,
    recognitionMode: settings.recognitionMode,
    showWidget: settings.showWidget,
  };
}

const recognitionModes: Array<{
  value: RecognitionMode;
  title: string;
  description: string;
}> = [
  {
    value: "final",
    title: "Final typing",
    description: "Insert the full transcript when you stop. Applies dictionary entries.",
  },
  {
    value: "live",
    title: "Live typing",
    description: "Type stable words as you speak. Earlier words stay in place.",
  },
];

const injectionMethods: Array<{
  value: Draft["injectionMethod"];
  title: string;
  description: string;
}> = [
  {
    value: "auto",
    title: "Automatic",
    description:
      "Recommended. macOS pastes from the clipboard and restores it; Windows types Unicode directly and falls back to pasting.",
  },
  {
    value: "clipboard",
    title: "Clipboard paste",
    description:
      "Writes the text to the clipboard, sends the paste shortcut, then restores your previous clipboard when it is still safe.",
  },
  {
    value: "native",
    title: "Native Unicode typing",
    description:
      "Sends Unicode keystrokes one batch at a time. Never touches the clipboard; works best for short text.",
  },
];

export function Settings({
  snapshot,
  devices,
  devicesError,
  refreshDevices,
  onNotice,
  initialCategory,
  translationProgress,
}: Props) {
  const [category, setCategory] = useState(initialCategory);
  const saved = fromSettings(snapshot.settings);
  const [edits, setEdits] = useState<Draft | null>(null);
  const draft = edits ?? saved;
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: "good" | "bad"; text: string } | null>(null);
  function setDraft(value: Draft | null) {
    setFeedback(null);
    setEdits(value);
  }

  const activeModel = snapshot.models.find((m) => m.id === snapshot.settings.activeModel) ?? null;
  const dirty =
    edits !== null && (Object.keys(saved) as (keyof Draft)[]).some((key) => draft[key] !== saved[key]);
  const languageOptions = useMemo(() => {
    const variants = activeModel?.languageVariants ?? [];
    const supported = variants.length ? variants : (activeModel?.languages ?? []);
    const options = [...supported];
    if (draft.language && !options.includes(draft.language)) options.unshift(draft.language);
    return options;
  }, [activeModel, draft.language]);

  const source = baseLanguage(draft.language);
  const targets = snapshot.settings.translationLanguages.filter((code) => code !== source);
  const canTranslate = snapshot.settings.translationLanguages.includes(source);
  const plan = useTranslationPlan(canTranslate ? draft.language : "", draft.translationTarget, saving);
  const download = plan?.bytes && additionalBytes(plan.bytes);

  async function save(repairTranslation = false) {
    setSaving(true);
    setFeedback(null);
    try {
      await updateSettings({
        ...snapshot.settings,
        repairTranslation,
        language: draft.language.trim() ? draft.language.trim() : null,
        translationTarget: draft.translationTarget || null,
        inputDevice: draft.inputDevice.trim() ? draft.inputDevice : null,
        injectionMethod: draft.injectionMethod,
        restoreClipboard: draft.restoreClipboard,
        pasteSettleMs: Math.max(0, Math.min(5000, Math.round(Number(draft.pasteSettleMs) || 0))),
        recognitionMode: draft.recognitionMode,
        showWidget: draft.showWidget,
      });
      setEdits((latest) => (latest === draft ? null : latest));
      setFeedback({ tone: "good", text: "Settings saved and applied." });
    } catch (error) {
      const text = errorMessage(error);
      setFeedback({ tone: "bad", text });
      onNotice(null);
    } finally {
      setSaving(false);
    }
  }

  async function requestAccess() {
    try {
      await requestPermissions();
    } catch (error) {
      onNotice(errorMessage(error));
    }
  }

  const permissions = snapshot.injector.permissions;
  const granted = permissions === "granted" || permissions === "not_required";

  return (
    <div data-unsaved={dirty || undefined} className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1>Settings</h1>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="ghost"
            disabled={!dirty || saving}
            onClick={() => {
              setDraft(null);
            }}
          >
            Revert
          </Button>
          <Button variant="primary" disabled={!dirty || saving} onClick={() => void save()}>
            {saving ? <LoaderCircle className="size-4 animate-spin" /> : <Save className="size-4" />}
            {saving && draft.translationTarget ? "Preparing translation…" : "Save changes"}
          </Button>
        </div>
      </div>

      <DownloadMeter label="Translation pair" progress={translationProgress} />
      <nav className="flex flex-wrap gap-5 border-b border-line" aria-label="Settings categories">
        {["Voice", "Text insertion", "Permissions", "Storage"].map((name) => (
          <button
            type="button"
            aria-pressed={category === name}
            key={name}
            className={cx(
              "border-b-2 py-2 text-sm font-medium",
              category === name
                ? "border-accent text-ink"
                : "border-transparent text-muted hover:text-ink",
            )}
            onClick={() => setCategory(name)}
          >
            {name}
          </button>
        ))}
      </nav>
      {feedback && (
        <div
          role="status"
          className={cx(
            "rounded-2xl border px-4 py-3 text-sm",
            feedback.tone === "good"
              ? "border-transparent bg-good-soft text-good"
              : "border-transparent bg-bad-soft text-bad",
          )}
        >
          {feedback.text}
        </div>
      )}

      {category === "Voice" && (
        <Card className="p-4">
          <SectionTitle icon={<Sparkles className="size-4 text-accent" />} title="Recognition" />
          <div className="mt-4 max-w-md">
            <Field
              label="Spoken language"
              htmlFor="language"
              hint={
                activeModel
                  ? `Languages of ${activeModel.displayName}. Automatic lets the model choose among them.`
                  : "Activate a model to choose a language."
              }
            >
              <LanguagePicker
                id="language" label="Spoken language"
                value={draft.language} codes={languageOptions}
                emptyLabel="Automatic (model decides)"
                disabled={!activeModel || saving}
                onChange={(language) => {
                  const base = baseLanguage(language);
                  const keepTarget = snapshot.settings.translationLanguages.includes(base) &&
                    base !== draft.translationTarget;
                  setDraft({ ...draft, language, translationTarget: keepTarget ? draft.translationTarget : "" });
                }}
              />
            </Field>
            <div className="mt-4">
              <Field
                label="Translate to"
                htmlFor="translation-target"
                hint={!source
                  ? "Choose a spoken language to enable translation."
                  : !canTranslate
                    ? "Local translation is unavailable for this spoken language."
                    : !draft.translationTarget
                      ? "Choose the language to type when you finish speaking."
                      : plan?.error ?? (download === undefined ? "Checking translation files…" :
                        download ? "Saving downloads " + formatBytes(download) + " for this direction only." :
                        "This direction is available offline. No download needed.")}
              >
                <LanguagePicker
                  id="translation-target" label="Translate to"
                  disabled={saving || !canTranslate}
                  value={draft.translationTarget} codes={targets}
                  emptyLabel="Off · Keep spoken language"
                  onChange={(translationTarget) => setDraft({
                    ...draft,
                    translationTarget,
                    recognitionMode: translationTarget ? "final" : draft.recognitionMode,
                  })}
                />
              </Field>
              {draft.translationTarget && !dirty && (
                <Button variant="secondary" disabled={saving} onClick={() => void save(true)}>
                  Verify and repair translation packs
                </Button>
              )}
            </div>
          </div>

          <div className="mt-5">
            <div className="mb-2 text-sm font-medium text-ink">Typing mode</div>
            {draft.translationTarget && (
              <p className="mb-2 text-xs text-muted">
                Translation is on. Selecting either typing mode turns it off when you save.
              </p>
            )}
            <div className="grid gap-2.5 sm:grid-cols-2">
              {recognitionModes.map((mode) => {
                const selected = !draft.translationTarget && draft.recognitionMode === mode.value;
                return (
                  <button
                    disabled={saving}
                    aria-pressed={selected}
                    key={mode.value}
                    type="button"
                    onClick={() => setDraft({ ...draft, recognitionMode: mode.value, translationTarget: "" })}
                    className={cx(
                      "focus-ring rounded-lg border p-3 text-start transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                      selected
                        ? "border-accent bg-accent-soft"
                        : "border-line bg-surface-2 hover:border-accent/40",
                    )}
                  >
                    <div className="flex items-center gap-2">
                      <span
                        className={cx(
                          "flex size-4 items-center justify-center rounded-full border",
                          selected ? "border-accent bg-accent text-accent-ink" : "border-line",
                        )}
                      >
                        {selected && <Check className="size-3" strokeWidth={3} />}
                      </span>
                      <span className="text-sm font-semibold">{mode.title}</span>
                    </div>
                    <p className="mt-2 text-xs leading-relaxed text-muted">{mode.description}</p>
                  </button>
                );
              })}
            </div>
            {draft.recognitionMode === "live" && draft.injectionMethod === "auto" && (
              <p className="mt-2 text-xs leading-relaxed text-muted">
                Live typing with Automatic insertion uses native Unicode typing on macOS so the
                clipboard is not touched for every committed segment.
              </p>
            )}
          </div>

          <div className="mt-5 border-t border-line pt-5">
            <Toggle
              checked={draft.showWidget}
              onChange={(value) => setDraft({ ...draft, showWidget: value })}
              label="Show the floating recording widget"
              description="Pause, finish or cancel without moving focus from the destination app."
            />
          </div>
        </Card>
      )}

      {category === "Voice" && (
        <Card className="p-4">
          <div className="flex items-center justify-between gap-3">
            <SectionTitle icon={<Mic className="size-4 text-accent" />} title="Audio" />
            <button
              type="button"
              onClick={refreshDevices}
              className="focus-ring inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-xs text-muted hover:bg-surface-2 hover:text-ink"
            >
              <RefreshCw className="size-3.5" /> Refresh devices
            </button>
          </div>
          <div className="mt-4">
            <Field
              label="Microphone"
              htmlFor="device"
              hint={
                devicesError
                  ? `Device list unavailable: ${devicesError}`
                  : "The system default follows your operating system's input selection."
              }
            >
              <select
                id="device"
                dir="auto"
                value={draft.inputDevice}
                onChange={(event) => setDraft({ ...draft, inputDevice: event.target.value })}
                className={selectClass}
              >
                <option value="">System default</option>
                {draft.inputDevice && !devices.some((d) => d.id === draft.inputDevice) && (
                  <option value={draft.inputDevice}>Selected microphone unavailable</option>
                )}
                {devices.map((device) => (
                  <option key={device.id} dir="auto" value={device.id}>
                    {device.name}
                    {device.isDefault ? " (default)" : ""} ·{" "}
                    {device.sampleRate > 0 ? `${(device.sampleRate / 1000).toFixed(1)} kHz` : "?"} ·{" "}
                    {device.channels} ch
                  </option>
                ))}
              </select>
            </Field>
          </div>
        </Card>
      )}

      {category === "Text insertion" && (
        <Card className="p-4">
          <SectionTitle icon={<Clipboard className="size-4 text-accent" />} title="Text insertion" />
          <div className="mt-4 grid gap-2.5 sm:grid-cols-3">
            {injectionMethods.map((method) => {
              const selected = draft.injectionMethod === method.value;
              return (
                <button
                  key={method.value}
                  aria-pressed={selected}
                  type="button"
                  onClick={() => setDraft({ ...draft, injectionMethod: method.value })}
                  className={cx(
                    "focus-ring rounded-lg border p-3 text-start transition-colors",
                    selected
                      ? "border-accent bg-accent-soft"
                      : "border-line bg-surface-2 hover:border-accent/40",
                  )}
                >
                  <div className="flex items-center gap-2">
                    <span
                      className={cx(
                        "flex size-4 items-center justify-center rounded-full border",
                        selected ? "border-accent bg-accent text-accent-ink" : "border-line",
                      )}
                    >
                      {selected && <Check className="size-3" strokeWidth={3} />}
                    </span>
                    <span className="text-sm font-semibold">{method.title}</span>
                  </div>
                  <p className="mt-2 text-xs leading-relaxed text-muted">{method.description}</p>
                </button>
              );
            })}
          </div>

          <div className="mt-5 space-y-4 border-t border-line pt-5">
            <Toggle
              checked={draft.restoreClipboard}
              onChange={(value) => setDraft({ ...draft, restoreClipboard: value })}
              label="Restore the clipboard after pasting"
              description="The previous clipboard contents are restored only if no other application changed the clipboard in the meantime."
            />
            <div className="grid gap-4 sm:grid-cols-2">
              <Field
                label="Clipboard restore delay (ms)"
                htmlFor="settle"
                hint="How long to wait for the target application to consume the paste before restoring the clipboard (0–5000 ms). Only used by the clipboard path."
              >
                <input
                  id="settle"
                  type="number"
                  min={0}
                  max={5000}
                  step={25}
                  value={draft.pasteSettleMs}
                  onChange={(event) =>
                    setDraft({ ...draft, pasteSettleMs: Number(event.target.value) })
                  }
                  className={inputClass}
                />
              </Field>
            </div>
          </div>
        </Card>
      )}

      {category === "Permissions" && (
        <Card className="p-4">
          <SectionTitle icon={<ShieldCheck className="size-4 text-accent" />} title="Permissions" />
          {snapshot.microphonePermission && (
            <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-b border-line pb-4">
              <div>
                <div className="flex items-center gap-2 text-sm">
                  Microphone
                  <Badge tone={snapshot.microphonePermission === "granted" ? "good" : "warn"}>
                    {snapshot.microphonePermission === "not_determined"
                      ? "Not requested yet"
                      : snapshot.microphonePermission}
                  </Badge>
                </div>
                <p className="mt-1 text-xs text-muted">Required to hear your voice on this Mac.</p>
              </div>
              {snapshot.microphonePermission !== "granted" && (
                <Button
                  variant="secondary"
                  onClick={() => void microphoneAccess().then(refreshDevices).catch((e) => onNotice(errorMessage(e)))}
                >
                  {snapshot.microphonePermission === "not_determined" ? "Allow microphone" : "Open Microphone settings"}
                </Button>
              )}
            </div>
          )}
          <div className="mt-4 flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-2">
              <div className="flex flex-wrap items-center gap-2 text-sm">
                <span className="text-muted">Backend:</span>
                <Badge>{snapshot.injector.name}</Badge>
                <span className="text-muted">Status:</span>
                <Badge tone={granted ? "good" : "bad"}>
                  {permissions === "granted"
                    ? "Accessibility granted"
                    : permissions === "denied"
                      ? "Accessibility not granted"
                      : permissions === "not_required"
                        ? "No permission required"
                        : "Unknown"}
                </Badge>
              </div>
              <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted">
                <Capability ok={snapshot.injector.capabilities.nativeUnicodeTyping}>
                  Native Unicode typing
                </Capability>
                <Capability ok={snapshot.injector.capabilities.clipboardPaste}>
                  Clipboard paste
                </Capability>
                <Capability ok={snapshot.injector.capabilities.targetCapture}>
                  Target app detection
                </Capability>
                <Capability ok={snapshot.injector.capabilities.replaceOwnedText}>
                  Replace previously typed text
                </Capability>
              </div>
            </div>
            {permissions !== "not_required" && (
              <Button variant="secondary" onClick={() => void requestAccess()}>
                <ShieldCheck className="size-4" />
                {permissions === "granted" ? "Re-check permissions" : "Request access"}
              </Button>
            )}
          </div>
          {permissions === "denied" && (
            <p className="mt-3 text-xs leading-relaxed text-muted">
              On macOS, open System Settings → Privacy &amp; Security → Accessibility and enable
              TalkNib. Without this permission TalkNib cannot detect the target app or insert text.
            </p>
          )}
        </Card>
      )}

      {category === "Storage" && (
        <Card className="p-4">
          <SectionTitle icon={<FolderOpen className="size-4 text-accent" />} title="Data directory" />
          <div className="mt-3 rounded-xl border border-line bg-surface-2 px-3.5 py-2.5 font-mono text-xs text-muted select-text break-all">
            <bdi>{snapshot.dataDir}</bdi>
          </div>
          <p className="mt-2 text-xs leading-relaxed text-muted">
            Models and config.toml are stored here. Session history is kept in memory only.
          </p>
        </Card>
      )}
    </div>
  );
}

function SectionTitle({ icon, title }: { icon: React.ReactNode; title: string }) {
  return (
    <div className="flex items-center gap-2">
      {icon}
      <h2 className="text-sm font-semibold tracking-tight">{title}</h2>
    </div>
  );
}

function Capability({ ok, children }: { ok: boolean; children: React.ReactNode }) {
  return (
    <span className={cx("inline-flex items-center gap-1.5", !ok && "opacity-60")}>
      {ok ? (
        <Check className="size-3.5 text-good" strokeWidth={3} />
      ) : (
        <X className="size-3.5 text-muted" />
      )}
      {children}
    </span>
  );
}
