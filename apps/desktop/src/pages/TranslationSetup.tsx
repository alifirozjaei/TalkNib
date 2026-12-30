import { DownloadMeter } from "./DownloadMeter";
import { baseLanguage, languageName, LanguagePicker } from "./LanguagePicker";
import { useEffect, useState } from "react";
import { ArrowRight, CheckCircle2, Download, HardDrive, LoaderCircle, Mic, TextCursorInput } from "lucide-react";
import { errorMessage, previewTranslation } from "../api";
import type { AppSnapshot, SettingsUpdate } from "../types";
import { Badge, Button, Card, Field, formatBytes } from "../ui";

type Plan = [number, number, number];

export function useTranslationPlan(source: string, target: string, busy: boolean) {
  const [preview, setPreview] = useState<{
    source: string;
    target: string;
    bytes?: Plan;
    error?: string;
  } | null>(null);

  useEffect(() => {
    setPreview(null);
    if (!source || !target || busy) return;
    let cancelled = false;
    previewTranslation(source, target).then(
      (bytes) => { if (!cancelled) setPreview({ source, target, bytes }); },
      (error) => { if (!cancelled) setPreview({ source, target, error: errorMessage(error) }); },
    );
    return () => { cancelled = true; };
  }, [source, target, busy]);

  if (busy || preview?.source !== source || preview.target !== target) return null;
  return preview;
}

export function additionalBytes(bytes: Plan) {
  return bytes[0] + bytes[1] + bytes[2];
}

interface Props {
  snapshot: AppSnapshot;
  busy: boolean;
  applying: boolean;
  onTyping: () => void;
  onInstall: (id: string) => void;
  onActivate: (id: string) => void;
  progress: Record<string, import("../types").DownloadProgress>;
  onApply: (changes: Partial<SettingsUpdate>) => Promise<void>;
}

export function TranslationSetup({ snapshot, busy, applying, onTyping, onInstall, onActivate, progress, onApply }: Props) {
  const { settings } = snapshot;
  const available = settings.translationLanguages;
  const recording = ["starting", "recording", "paused", "processing", "injecting"].includes(snapshot.session.state);
  const sources = [...new Set(snapshot.models.flatMap((model) =>
    model.languageVariants.length ? model.languageVariants : model.languages,
  ))].filter((code) => available.includes(baseLanguage(code)));
  const [spoken, setSpoken] = useState(settings.language ?? "");
  const [output, setOutput] = useState(settings.translationTarget ?? "");
  const source = sources.includes(spoken) ? spoken : sources.length === 1 ? sources[0] : "";
  const targets = available.filter((code) => code !== baseLanguage(source));
  const target = targets.includes(output) ? output : "";
  const compatible = snapshot.models.filter((model) =>
    (model.languageVariants.length ? model.languageVariants : model.languages)
      .some((variant) => variant === source || baseLanguage(variant) === source),
  );
  const model = compatible.find((entry) => entry.id === settings.activeModel)
    ?? compatible.find((entry) => entry.state === "installed" || entry.state === "update_available")
    ?? compatible.sort((a, b) => a.downloadSize - b.downloadSize)[0];
  const ready = !!model && model.id === settings.activeModel;
  const installed = model?.state === "installed" || model?.state === "update_available";
  const plan = useTranslationPlan(source, target, busy);
  const pairProgress = progress["translation:pair"];
  const active = source === settings.language && target === settings.translationTarget;
  const bytes = plan?.bytes;
  const missing = bytes && additionalBytes(bytes);
  const targetName = target && languageName(target);
  const sourceName = source && languageName(source);

  return (
    <Card className="space-y-4 p-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-base font-semibold">Translate dictation</h2>
        {settings.translationTarget && settings.language ? (
          <Badge tone="accent">
            <CheckCircle2 className="size-3" />
            Translation on · <bdi>{languageName(settings.language)} → {languageName(settings.translationTarget)}</bdi>
          </Badge>
        ) : <Badge>Translation off</Badge>}
      </div>
      {recording && (
        <p role="status" className="text-sm text-warn">Finish dictation before changing your output mode.</p>
      )}
      <div className="grid grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-end gap-3">
        <Field label="I speak" htmlFor="spoken-pair">
          <LanguagePicker id="spoken-pair" label="I speak" disabled={busy}
            codes={sources} value={source}
            onChange={(next) => {
              setSpoken(next);
              if (baseLanguage(next) === target) setOutput(baseLanguage(source));
            }}
          />
        </Field>
        <ArrowRight aria-hidden className="mb-2.5 size-4 text-accent" />
        <Field label="Type in" htmlFor="output-pair">
          <LanguagePicker id="output-pair" label="Type in" disabled={busy}
            codes={targets} value={target} onChange={setOutput} />
        </Field>
      </div>
      {source && model && !ready && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-line p-3">
          <div className="text-sm">
            <p className="font-medium">Typing model · {model.displayName}</p>
            <p className="mt-1 text-xs text-muted">
              {installed ? "Installed" : formatBytes(model.downloadSize) + " download"} · Required to recognize {sourceName} speech.
            </p>
          </div>
          <div className="flex gap-2">
            <Button size="sm" variant="ghost" onClick={onTyping}>Other models</Button>
            <Button size="sm" disabled={busy || snapshot.engine.state === "loading" ||
              ["downloading", "verifying", "installing"].includes(progress[model.id]?.phase)}
              onClick={() => installed ? onActivate(model.id) : onInstall(model.id)}>
              {installed ? "Use typing model" : "Install typing model"}
            </Button>
          </div>
          <DownloadMeter label={model.displayName} progress={progress[model.id]} />
        </div>
      )}
      <DownloadMeter label="Translation pair" progress={pairProgress} />
      <div aria-live="polite">
        {pairProgress ? null : !source || !target ? (
          <p className="text-sm text-muted">
            Choose the two languages, then turn on translation. You can switch back to dictation on the Dashboard.
          </p>
        ) : plan?.error ? <p role="alert" className="text-sm text-bad">{plan.error}</p> :
          bytes ? (
            <ul className="divide-y divide-line rounded-lg border border-line bg-surface-2/50 px-3 text-sm">
              {[
                { label: "Shared translation engine", icon: HardDrive },
                { label: sourceName + " · translate from", icon: Mic },
                { label: targetName + " · translate into", icon: TextCursorInput },
              ].map(({ label, icon: Icon }, index) => (
                <li key={label} className="flex items-center justify-between gap-2 py-2.5">
                  <span className="inline-flex items-center gap-2">
                    <Icon aria-hidden className="size-4 text-muted" />{label}
                  </span>
                  <span className="text-xs tabular-nums text-muted">
                    {bytes[index] ? formatBytes(bytes[index]) : "Installed"}
                  </span>
                </li>
              ))}
            </ul>
          ) : <p role="status" className="text-sm text-muted">{applying ? "Updating translation files…" : "Checking local files…"}</p>}
      </div>
      {source && target && (
        <p className="text-xs text-muted">
          Only {sourceName} → {targetName} will be set up. TalkNib types the translation when you stop recording.
        </p>
      )}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <span role="status" className="text-sm font-medium">
          {missing !== undefined && (missing ? formatBytes(missing) + " to download" : "Ready offline")}
        </span>
        <div className="flex flex-wrap gap-2">
          {settings.translationTarget && (
            <Button disabled={busy || recording} onClick={() => void onApply({ translationTarget: null })}>
              Turn off translation
            </Button>
          )}
          <Button variant="primary" disabled={busy || recording || !ready || missing === undefined || (active && !missing)}
            onClick={() => void onApply({
              language: source, translationTarget: target, recognitionMode: "final",
              repairTranslation: active,
            })}>
            {applying && !pairProgress ? <LoaderCircle className="size-4 animate-spin" /> :
              !!missing && <Download className="size-4" />}
            {pairProgress ? "Downloading…" : applying ? "Applying…" : active
              ? missing ? "Repair translation" : "Translation on"
              : missing ? "Download & turn on" : settings.translationTarget ? "Apply languages" : "Turn on translation"}
          </Button>
        </div>
      </div>
    </Card>
  );
}
