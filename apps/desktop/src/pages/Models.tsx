import { DownloadMeter } from "./DownloadMeter";
import { TranslationSetup } from "./TranslationSetup";
import { type ReactNode, useMemo, useRef, useState } from "react";
import {
  CheckCircle2,
  Download,
  HardDrive,
  LoaderCircle,
  Pause,
  Play,
  Search,
  Trash2,
} from "lucide-react";
import type { AppSnapshot, DownloadProgress, ModelView, SettingsUpdate, TranslationDirection } from "../types";
import { Badge, Button, Card, cx, formatBytes, inputClass } from "../ui";

interface Props {
  openTranslation?: boolean;
  snapshot: AppSnapshot;
  progress: Record<string, DownloadProgress>;
  onInstall: (modelId: string) => void;
  onPause: (modelId: string) => void;
  onCancel: (modelId: string) => void;
  onUninstall: (modelId: string) => void;
  onActivate: (modelId: string) => void;
  busyModel: string | null;
  onConfigureTranslation: () => void;
  onApplyPair: (changes: Partial<SettingsUpdate>) => Promise<void>;
  onManageTranslation: (code: string, direction: TranslationDirection, remove: boolean) => Promise<void>;
}

function isInstalled(model: ModelView) {
  return model.state === "installed" || model.state === "update_available";
}

function matches(model: ModelView, query: string): boolean {
  if (!query) return true;
  const q = query.trim().toLowerCase();
  const haystack = [model.id, model.displayName, ...model.languages, ...model.languageVariants]
    .join(" ")
    .toLowerCase();
  return q.split(/\s+/).every((word) => haystack.includes(word));
}

export function Models({
  openTranslation,
  snapshot,
  progress,
  onInstall,
  onPause,
  onCancel,
  onUninstall,
  onActivate,
  busyModel,
  onConfigureTranslation,
  onApplyPair,
  onManageTranslation,
}: Props) {
  const [query, setQuery] = useState("");
  const [onlyInstalled, setOnlyInstalled] = useState(false);

  const [kind, setKind] = useState<"All" | "Typing" | "Translation">(openTranslation ? "Translation" : "All");
  const [manageFiles, setManageFiles] = useState(false);
  const languageCodes = snapshot.settings.translationLanguages;
  const translations = useMemo(() => {
    const names = new Intl.DisplayNames(undefined, { type: "language" });
    return languageCodes.map((code) => ({
      code,
      name: names.of(code) ?? code,
      nativeName: new Intl.DisplayNames([code], { type: "language", fallback: "none" }).of(code),
    })).sort((a, b) => a.name.localeCompare(b.name));
  }, [languageCodes]);

  const typing = kind === "Translation" ? [] : snapshot.models;
  const packs = kind === "Typing" ? [] : translations;
  const installedCount = typing.filter(isInstalled).length +
    packs.filter(({ code }) => snapshot.installedTranslationPacks[code]?.length).length;
  const filtered = typing.filter((model) =>
    matches(model, query) && (!onlyInstalled || isInstalled(model)),
  );
  const filteredPacks = packs.filter(({ code, name, nativeName }) =>
    (!onlyInstalled || snapshot.installedTranslationPacks[code]?.length) &&
    query.trim().toLowerCase().split(/\s+/).every((word) =>
      [name, nativeName, code].join(" ").toLowerCase().includes(word)),
  );

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div className="min-w-52 flex-1">
          <h1 className="text-2xl font-semibold tracking-tight">Models</h1>
          <p className="mt-1 text-sm text-muted">
            {kind === "Translation"
              ? "Choose one language pair. TalkNib checks what you already have before downloading."
              : "Downloads are verified with SHA-256. Shared files download once."}
          </p>
        </div>
        <div className="flex items-center gap-2 rounded-lg border border-line bg-surface px-3.5 py-2 text-sm">
          <HardDrive className="size-4 text-muted" />
          <span className="font-medium">{formatBytes(snapshot.storageBytes)}</span>
          <span className="text-muted">on disk</span>
        </div>
      </div>

      <div role="group" aria-label="Model type" className="flex flex-wrap gap-1 rounded-lg border border-line bg-surface p-1 w-fit">
        {(["All", "Typing", "Translation"] as const).map((value) => (
          <button
            key={value}
            type="button"
            aria-pressed={kind === value}
            onClick={() => {
              if (value === "Translation") setManageFiles(false);
              setKind(value);
              setQuery("");
              setOnlyInstalled(false);
            }}
            className={cx(
              "focus-ring rounded-md px-4 py-2 text-sm font-medium transition-colors",
              kind === value ? "bg-accent-soft text-accent" : "text-muted hover:bg-surface-2 hover:text-ink",
            )}
          >
            {value}
          </button>
        ))}
      </div>

      {kind !== "Translation" && snapshot.shared.length > 0 && (
        <Card className="p-4">
          <div className="flex flex-wrap items-center gap-2">
            <span className="mr-1 text-[11px] font-semibold uppercase tracking-wider text-muted">
              Shared resources
            </span>
            {snapshot.shared.map((resource) => (
              <span
                key={resource.id}
                className={cx(
                  "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs",
                  resource.installed
                    ? "border-transparent bg-good-soft text-good"
                    : "border-line bg-surface-2 text-muted",
                )}
                title={`${resource.displayName} · ${resource.license}${
                  resource.installed ? "" : resource.required ? " · required" : " · optional"
                }`}
              >
                <span
                  className={cx(
                    "size-1.5 rounded-full",
                    resource.installed ? "bg-good" : "bg-muted/50",
                  )}
                />
                {resource.displayName}
                {!resource.required && !resource.installed && (
                  <span className="opacity-70">optional</span>
                )}
              </span>
            ))}
          </div>
        </Card>
      )}

      {kind === "Translation" && (
        <>
          <TranslationSetup
            onInstall={onInstall}
            onActivate={onActivate}
            progress={progress}
            snapshot={snapshot}
            busy={busyModel !== null}
            applying={busyModel === "translation:pair"}
            onTyping={() => { setKind("Typing"); setOnlyInstalled(false); setQuery(""); }}
            onApply={onApplyPair}
          />
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="text-sm font-semibold">Language files</h2>
            <Button size="sm" aria-expanded={manageFiles}
              onClick={() => {
                if (!manageFiles) {
                  setOnlyInstalled(Object.keys(snapshot.installedTranslationPacks).length > 0);
                  setQuery("");
                }
                setManageFiles(!manageFiles);
              }}>
              {manageFiles ? "Hide individual files" : "Manage individual files"} · {installedCount} installed
            </Button>
          </div>
        </>
      )}

      {(kind !== "Translation" || manageFiles) && (
        <div id="model-catalog" className="space-y-4">
          <div className="flex flex-wrap items-center gap-3">
            <div className="relative min-w-56 flex-1">
              <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted" />
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="Search by language name or code"
                className={cx(inputClass, "pl-9")}
                aria-label="Search models"
                dir="auto"
              />
            </div>
            <label className="flex cursor-pointer items-center gap-2 rounded-lg border border-line bg-surface px-3.5 py-2.5 text-sm">
              <input
                type="checkbox"
                checked={onlyInstalled}
                onChange={(event) => setOnlyInstalled(event.target.checked)}
                className="size-4 accent-[var(--accent)]"
              />
              <span>
                Installed only{" "}
                <span className="text-muted">
                  ({installedCount}/{typing.length + packs.length})
                </span>
              </span>
            </label>
          </div>

          <div className="space-y-2">
            {filtered.length === 0 && filteredPacks.length === 0 && (
              <Card className="p-10 text-center text-sm text-muted">{query.trim() ? "No models match your search." : "No installed models in this category."}</Card>
            )}
            {filtered.map((model) => (
              <ModelRow
                key={model.id}
                model={model}
                progress={progress[model.id]}
                engineLoading={snapshot.engine.state === "loading"}
                busy={busyModel === model.id}
                onInstall={onInstall}
                onPause={onPause}
                onCancel={onCancel}
                onUninstall={onUninstall}
                onActivate={onActivate}
              />
            ))}
            {filteredPacks.map(({ code, name, nativeName }) => (
              <TranslationRow
                key={code}
                code={code}
                name={name}
                nativeName={nativeName}
                roles={snapshot.installedTranslationPacks[code] ?? []}
                settings={snapshot.settings}
                busyModel={busyModel}
                progress={progress["translation:" + code]}
                onConfigureActive={onConfigureTranslation}
                onManage={onManageTranslation}
              />
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

const directionLabels = {
  source: "Source",
  target: "Target",
  both: "Both",
} as const;

function TranslationRow({
  code, name, nativeName, roles, settings, busyModel, progress, onManage, onConfigureActive,
}: {
  code: string;
  name: string;
  nativeName?: string;
  roles: AppSnapshot["installedTranslationPacks"][string];
  settings: AppSnapshot["settings"];
  busyModel: string | null;
  progress?: DownloadProgress;
  onManage: Props["onManageTranslation"];
  onConfigureActive: () => void;
}) {
  const [selection, setSelection] = useState<TranslationDirection | null>(null);
  const direction = selection ?? (roles.length === 1 ? roles[0] : roles.length === 2 ? "both" : "source");
  const dialog = useRef<HTMLDialogElement>(null);
  const source = settings.language?.split(/[-_]/)[0].toLowerCase();
  const active = settings.translationTarget && source === code
    ? "source"
    : settings.translationTarget === code ? "target" : null;
  const installed = direction === "both" ? roles.length === 2 : roles.includes(direction);
  const protectedPack = !!active && (direction === "both" || direction === active);
  const pending = busyModel === "translation:" + code || progress?.phase === "downloading" || progress?.phase === "verifying";
  const busy = pending || !!busyModel?.startsWith("translation:");
  const label = directionLabels[direction];
  const sizes = settings.translationPackBytes;
  // Downloaded gzip files are also the installed files. Both directions share two packs.
  const bytes = sizes.core + sizes[code] +
    (direction === "target" ? 0 : sizes[code + "_in"]) +
    (direction === "source" ? 0 : sizes[code + "_out"]);
  const title = nativeName && nativeName !== name && nativeName !== code
    ? <>{name} <bdi lang={code} className="font-normal text-muted">{nativeName}</bdi></>
    : name;

  return (
    <ModelCard
      title={title}
      kind="Translation"
      active={!!active}
      modelId={"tinytranslate-" + code}
      downloadSize={bytes}
      installedSize={bytes}
      license="Apache-2.0"
      attribution="TinyTranslate · Compressed files include shared components, downloaded only once."
      languages={[code]}
      badges={
        <>
          {roles.length > 0 && !active && <Badge tone="good">Installed</Badge>}
          {roles.map((role) => <Badge key={role}>{directionLabels[role]}</Badge>)}
        </>
      }
      controls={
        <fieldset disabled={busy} className="flex items-center rounded-md border border-line bg-bg/70 p-0.5 disabled:opacity-60">
          <legend className="sr-only">Translation direction for {name}</legend>
          {Object.entries(directionLabels).map(([key, text]) => (
            <label key={key} className="relative">
              <input
                type="radio"
                name={"direction-" + code}
                value={key}
                className="peer sr-only"
                checked={direction === key}
                onChange={() => setSelection(key as TranslationDirection)}
              />
              <span className="flex h-[26px] cursor-pointer items-center justify-center rounded px-2.5 text-xs font-medium text-muted transition-colors hover:text-ink peer-checked:bg-accent-soft peer-checked:text-accent peer-focus-visible:outline-2 peer-focus-visible:outline-accent">
                {text}
              </span>
            </label>
          ))}
        </fieldset>
      }
      actions={
        pending ? (
          <span role="status" className="inline-flex items-center gap-1.5 text-xs text-muted">
            <LoaderCircle aria-hidden className="size-3.5 animate-spin" />
            {installed ? "Removing…" : progress?.phase === "verifying" ? "Verifying…" : "Downloading…"}
          </span>
        ) : installed ? (
          <>
            {!protectedPack && (
              <Button size="sm" variant="secondary" disabled={busy} onClick={onConfigureActive}
                aria-label={"Use " + name + " in translation settings"}>
                Use
              </Button>
            )}
            <DeleteModelButton
              name={name + " · " + label}
              busy={busy}
              active={protectedPack}
              onDelete={() => dialog.current?.showModal()}
            />
          </>
        ) : (
          <InstallModelButton name={name + " · " + label} busy={busy}
            onInstall={() => void onManage(code, direction, false)} />
        )
      }
    >
      <DownloadMeter label={name + " · " + label} progress={progress} />
      <dialog ref={dialog} aria-labelledby={"remove-pack-" + code} className="glass m-auto w-96 rounded-xl p-5 text-ink">
        <h2 id={"remove-pack-" + code} className="font-semibold">Remove translation files?</h2>
        <p className="mt-2 text-sm text-muted">
          Remove {name} as {direction === "both" ? "both source and target" : "a " + direction} from this device?
          Files used by other packs will be kept.
        </p>
        <form method="dialog" className="mt-5 flex justify-end gap-3">
          <Button type="submit" variant="secondary">Keep files</Button>
          <Button type="submit" variant="danger" onClick={() => void onManage(code, direction, true)}>
            Remove files
          </Button>
        </form>
      </dialog>
    </ModelCard>
  );
}

function ModelRow({
  model,
  progress,
  engineLoading,
  busy,
  onInstall,
  onPause,
  onCancel,
  onUninstall,
  onActivate,
}: {
  model: ModelView;
  progress?: DownloadProgress;
  engineLoading: boolean;
  busy: boolean;
  onInstall: (id: string) => void;
  onPause: (id: string) => void;
  onCancel: (id: string) => void;
  onUninstall: (id: string) => void;
  onActivate: (id: string) => void;
}) {
  const downloading =
    progress &&
    (progress.phase === "downloading" ||
      progress.phase === "verifying" ||
      progress.phase === "installing");
  const failed = progress?.phase === "failed";
  const paused = !downloading && !failed && model.state === "paused";
  const installed = isInstalled(model);
  const updateAvailable = model.state === "update_available";

  const variants = model.languageVariants.length ? model.languageVariants : model.languages;

  return (
    <ModelCard
      title={model.displayName}
      kind="Typing"
      active={model.isActive}
      modelId={model.id}
      downloadSize={model.downloadSize}
      installedSize={model.installedSize}
      license={model.license}
      attribution={model.attribution}
      languages={variants}
      badges={
        <>
          {updateAvailable && <Badge tone="warn">Update available</Badge>}
          {model.state === "installed" && !model.isActive && <Badge tone="good">Installed</Badge>}
          {paused && <Badge tone="warn">Paused</Badge>}
          {failed && <Badge tone="bad">Failed</Badge>}
        </>
      }
      actions={
        <>
          {downloading && progress.phase === "downloading" && (
            <>
              <Button size="sm" variant="secondary" disabled={busy} onClick={() => onPause(model.id)}>
                <Pause className="size-3.5" /> Pause
              </Button>
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => onCancel(model.id)}>
                Cancel
              </Button>
            </>
          )}
          {downloading && progress.phase !== "downloading" && (
            <span className="inline-flex items-center gap-1.5 text-xs text-muted">
              <LoaderCircle className="size-3.5 animate-spin" />
              {progress.phase === "verifying" ? "Verifying" : "Installing"}
            </span>
          )}
          {paused && (
            <>
              <Button size="sm" variant="primary" disabled={busy} onClick={() => onInstall(model.id)}>
                <Play className="size-3.5" /> Resume
              </Button>
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => onUninstall(model.id)}>
                Discard
              </Button>
            </>
          )}
          {failed && (
            <Button size="sm" variant="primary" disabled={busy} onClick={() => onInstall(model.id)}>
              <Download className="size-3.5" /> Retry
            </Button>
          )}
          {!downloading && !paused && !failed && !installed && (
            <InstallModelButton name={model.displayName} busy={busy} onInstall={() => onInstall(model.id)} />
          )}
          {installed && (
            <>
              {!model.isActive && (
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={busy || engineLoading}
                  onClick={() => onActivate(model.id)}
                >
                  Use
                </Button>
              )}
              {updateAvailable && (
                <Button size="sm" variant="primary" disabled={busy} onClick={() => onInstall(model.id)}>
                  <Download className="size-3.5" /> Update
                </Button>
              )}
              <DeleteModelButton
                name={model.displayName}
                busy={busy}
                active={model.isActive}
                onDelete={() => onUninstall(model.id)}
              />
            </>
          )}
        </>
      }
    >
      {downloading && <DownloadMeter label={model.displayName} progress={progress} />}
      {paused && (
        <DownloadMeter label={model.displayName} paused
          progress={{ phase: "paused", downloaded: model.downloadedBytes, total: model.downloadSize }} />
      )}
      {failed && (
        <div className="mt-2.5 text-xs leading-relaxed text-bad">
          Download failed: {progress.error ?? "unknown error"}
        </div>
      )}
    </ModelCard>
  );
}

function ModelCard({
  title, kind, active, modelId, downloadSize, installedSize, license, attribution,
  languages, badges, controls, actions, children,
}: {
  title: ReactNode;
  kind: "Typing" | "Translation";
  active: boolean;
  modelId: string;
  downloadSize: number;
  installedSize: number;
  license: string;
  attribution: string;
  languages: string[];
  badges: ReactNode;
  controls?: ReactNode;
  actions: ReactNode;
  children?: ReactNode;
}) {
  return (
    <Card className={cx("p-4 transition-colors", active && "border-accent/50")}>
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-h-8 flex-wrap items-center gap-2">
          <h3 className="text-sm font-semibold"><bdi>{title}</bdi></h3>
          <Badge>{kind}</Badge>
          {active && <Badge tone="accent"><CheckCircle2 className="size-3" /> Active</Badge>}
          {badges}
        </div>
        <div className="flex min-h-8 shrink-0 flex-wrap items-center justify-end gap-2">{actions}</div>
      </div>
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted">
        <span className="font-mono">{modelId}</span>
        <span aria-hidden>·</span>
        <span>{formatBytes(downloadSize)} download</span>
        <span aria-hidden>·</span>
        <span>{formatBytes(installedSize)} on disk</span>
        <span aria-hidden>·</span>
        <span title={attribution}>{license}</span>
      </div>
      <div className="mt-2 flex min-h-8 flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          {languages.map((language) => (
            <span key={language} dir="auto" className="rounded-md bg-surface-2 px-2 py-0.5 font-mono text-[11px] text-muted">
              {language}
            </span>
          ))}
        </div>
        {controls}
      </div>
      {children}
    </Card>
  );
}

function InstallModelButton({ name, busy, onInstall }: {
  name: string;
  busy: boolean;
  onInstall: () => void;
}) {
  return (
    <Button size="sm" variant="primary" disabled={busy} aria-label={"Install " + name} onClick={onInstall}>
      <Download className="size-3.5" />
      Install
    </Button>
  );
}

function DeleteModelButton({ name, active, busy, onDelete }: {
  name: string;
  active: boolean;
  busy: boolean;
  onDelete: () => void;
}) {
  const hint = active ? "Change the active model or language pair before deletion" : "Delete " + name + " from disk";
  return (
    <button
      type="button"
      aria-label={hint}
      title={hint}
      disabled={busy || active}
      onClick={onDelete}
      className="focus-ring inline-flex size-8 items-center justify-center rounded-lg text-muted transition-colors hover:bg-bad-soft hover:text-bad disabled:opacity-35 disabled:hover:bg-transparent disabled:hover:text-muted"
    >
      <Trash2 className="size-4" />
    </button>
  );
}
