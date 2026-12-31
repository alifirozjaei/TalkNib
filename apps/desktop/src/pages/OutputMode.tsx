import { AudioLines, Check, ChevronRight, Languages, LoaderCircle, TextCursorInput } from "lucide-react";
import type { AppSnapshot, RecognitionMode } from "../types";
import { cx } from "../ui";
import { baseLanguage, languageName } from "./LanguagePicker";

export type OutputMode = RecognitionMode | "translate";
export type LanguagePair = { language: string; translationTarget: string };

const choices = [
  { id: "final", label: "Dictate", icon: TextCursorInput },
  { id: "live", label: "Live typing", icon: AudioLines },
  { id: "translate", label: "Translate", icon: Languages },
] as const;

/** A quick switch must never silently start a download or guess between pairs. */
export function installedPair(snapshot: AppSnapshot, recent: LanguagePair | null) {
  const { settings, installedTranslationPacks: packs } = snapshot;
  const model = snapshot.models.find((m) => m.id === settings.activeModel);
  if (!model) return null;
  const variants = model.languageVariants.length ? model.languageVariants : model.languages;
  const sources = new Map<string, string>();
  for (const variant of variants) {
    const code = baseLanguage(variant);
    if (!packs[code]?.includes("source")) continue;
    if (settings.language && baseLanguage(settings.language) !== code) continue;
    if (!sources.has(code) || variant === code) sources.set(code, settings.language ?? variant);
  }
  const targets = Object.keys(packs).filter((code) => packs[code].includes("target"));
  const pairs = [...sources].flatMap(([source, language]) =>
    targets.filter((target) => target !== source).map((translationTarget) => ({ language, translationTarget })),
  );
  const previous = pairs.find((pair) =>
    pair.language === recent?.language && pair.translationTarget === recent.translationTarget);
  return previous ?? (pairs.length === 1 ? pairs[0] : null);
}

interface Props {
  snapshot: AppSnapshot;
  disabled: boolean;
  pending: OutputMode | null;
  pair: LanguagePair | null;
  onSelect: (mode: OutputMode) => void;
  onConfigure: () => void;
}

export function OutputModeControl({ snapshot, disabled, pending, pair, onSelect, onConfigure }: Props) {
  const { settings } = snapshot;
  const current = settings.translationTarget ? "translate" : settings.recognitionMode;
  const spoken = settings.language ? languageName(settings.language) : "Automatic";
  const direction = settings.translationTarget
    ? spoken + " → " + languageName(settings.translationTarget)
    : pair && languageName(pair.language) + " → " + languageName(pair.translationTarget);

  return (
    <div className="space-y-3 border-b border-line px-5 py-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-semibold">Output mode</h2>
        <div className="flex items-center gap-3">
          <span role="status" className={cx("inline-flex items-center gap-1.5 text-xs font-medium",
            settings.translationTarget ? "text-accent" : "text-muted")}>
            <span aria-hidden className={cx("size-1.5 rounded-full", settings.translationTarget ? "bg-accent" : "bg-muted")} />
            {settings.translationTarget ? "Translation on" : "Translation off"}
          </span>
          {settings.translationTarget && (
            <button type="button" disabled={disabled || !!pending} onClick={() => onSelect("final")}
              aria-label="Turn off translation"
              className="focus-ring rounded-md border border-line px-2.5 py-1 text-xs font-medium text-ink hover:bg-surface-2 disabled:opacity-50">
              Turn off
            </button>
          )}
        </div>
      </div>
      <div role="group" aria-label="Output mode" className="grid grid-cols-3 gap-1 rounded-xl border border-line bg-bg/70 p-1">
        {choices.map(({ id, label, icon: Icon }) => (
          <button type="button" key={id} aria-pressed={current === id}
            disabled={disabled || pending !== null}
            onClick={() => { if (id !== current) onSelect(id); }}
            className={cx(
              "focus-ring inline-flex min-h-10 items-center justify-center gap-2 rounded-lg px-2 text-sm font-medium transition-colors disabled:opacity-60",
              current === id ? "bg-accent-soft text-accent" : "text-muted hover:bg-surface-2 hover:text-ink",
            )}>
            {pending === id ? <LoaderCircle aria-hidden className="size-4 animate-spin" /> :
              <Icon aria-hidden className="size-4" />}
            {label}
            {current === id && <Check aria-hidden className="size-3.5" />}
          </button>
        ))}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <span aria-live="polite" className="text-muted">
          {current === "translate"
            ? "Types the translation when you stop recording."
            : current === "live" ? "Types your own words as you speak." : "Types your own words when you stop."}
        </span>
        <button type="button" disabled={disabled || !!pending} onClick={onConfigure}
          className="focus-ring inline-flex min-h-7 items-center gap-1 rounded-md font-medium text-accent hover:underline">
          {direction
            ? <><bdi>{direction}</bdi> · Change languages</>
            : "Set up translation"}
          <ChevronRight className="size-3.5" aria-hidden />
        </button>
      </div>
    </div>
  );
}
