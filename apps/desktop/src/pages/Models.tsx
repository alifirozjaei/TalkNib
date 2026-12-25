import { useMemo, useState } from "react";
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
import type { AppSnapshot, DownloadProgress, ModelView } from "../types";
import { Badge, Button, Card, cx, formatBytes, inputClass } from "../ui";

interface Props {
  snapshot: AppSnapshot;
  progress: Record<string, DownloadProgress>;
  onInstall: (modelId: string) => void;
  onPause: (modelId: string) => void;
  onCancel: (modelId: string) => void;
  onUninstall: (modelId: string) => void;
  onActivate: (modelId: string) => void;
  busyModel: string | null;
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
  snapshot,
  progress,
  onInstall,
  onPause,
  onCancel,
  onUninstall,
  onActivate,
  busyModel,
}: Props) {
  const [query, setQuery] = useState("");
  const [onlyInstalled, setOnlyInstalled] = useState(false);

  const installedCount = snapshot.models.filter(
    (m) => m.state === "installed" || m.state === "update_available",
  ).length;
  const filtered = useMemo(
    () =>
      snapshot.models.filter(
        (m) =>
          matches(m, query) &&
          (!onlyInstalled || m.state === "installed" || m.state === "update_available"),
      ),
    [snapshot.models, query, onlyInstalled],
  );

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div className="min-w-52 flex-1">
          <h1 className="text-2xl font-semibold tracking-tight">Models</h1>
          <p className="mt-1 text-sm text-muted">
            Local models are verified with SHA-256 before installation.
          </p>
        </div>
        <div className="flex items-center gap-2 rounded-lg border border-line bg-surface px-3.5 py-2 text-sm">
          <HardDrive className="size-4 text-muted" />
          <span className="font-medium">{formatBytes(snapshot.storageBytes)}</span>
          <span className="text-muted">on disk</span>
        </div>
      </div>

      {snapshot.shared.length > 0 && (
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

      <div className="flex flex-wrap items-center gap-3">
        <div className="relative min-w-56 flex-1">
          <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted" />
          <input
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder="Search by language, for example Persian or Italian"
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
              ({installedCount}/{snapshot.models.length})
            </span>
          </span>
        </label>
      </div>

      <div className="space-y-2">
        {filtered.length === 0 && (
          <Card className="p-10 text-center text-sm text-muted">No model matches “{query}”.</Card>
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
      </div>
    </div>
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
  const installed = model.state === "installed" || model.state === "update_available";
  const updateAvailable = model.state === "update_available";

  const percent = downloading
    ? progress.phase === "downloading"
      ? progress.percent
      : 100
    : paused && model.downloadSize > 0
      ? (model.downloadedBytes / model.downloadSize) * 100
      : 0;

  const variants = model.languageVariants.length ? model.languageVariants : model.languages;

  return (
    <Card className={cx("p-4 transition-colors", model.isActive && "border-accent/50")}>
      <div className="flex flex-wrap items-start gap-4">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="text-sm font-semibold">
              <bdi>{model.displayName}</bdi>
            </h3>
            {model.isActive && (
              <Badge tone="accent">
                <CheckCircle2 className="size-3" /> Active
              </Badge>
            )}
            {updateAvailable && <Badge tone="warn">Update available</Badge>}
            {model.state === "installed" && !model.isActive && <Badge tone="good">Installed</Badge>}
            {paused && <Badge tone="warn">Paused</Badge>}
            {failed && <Badge tone="bad">Failed</Badge>}
          </div>
          <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted">
            <span className="font-mono">{model.id}</span>
            <span aria-hidden>·</span>
            <span>{formatBytes(model.downloadSize)} download</span>
            <span aria-hidden>·</span>
            <span>{formatBytes(model.installedSize)} on disk</span>
            <span aria-hidden>·</span>
            <span title={model.attribution}>{model.license}</span>
          </div>
          <div className="mt-2.5 flex flex-wrap gap-1.5">
            {variants.map((variant) => (
              <span
                key={variant}
                dir="auto"
                className="rounded-md bg-surface-2 px-2 py-0.5 font-mono text-[11px] text-muted"
              >
                {variant}
              </span>
            ))}
          </div>

          {(downloading || paused) && (
            <div className="mt-3 max-w-xl">
              <div
                role="progressbar"
                aria-label={model.displayName}
                aria-valuenow={Math.round(Math.min(100, Math.max(0, percent)))}
                className="h-1.5 overflow-hidden rounded-full bg-surface-2"
              >
                <div
                  className={cx(
                    "h-full rounded-full transition-[width] duration-300",
                    paused ? "bg-warn" : "bg-accent",
                  )}
                  style={{ width: `${Math.min(100, Math.max(0, percent))}%` }}
                />
              </div>
              <div className="mt-1.5 text-xs text-muted">
                {downloading &&
                  (progress.phase === "downloading"
                    ? `${formatBytes(progress.downloaded)} of ${formatBytes(progress.total)} · ${progress.percent.toFixed(0)}%`
                    : progress.phase === "verifying"
                      ? "Verifying SHA-256 checksum…"
                      : "Installing…")}
                {paused &&
                  `${formatBytes(model.downloadedBytes)} of ${formatBytes(model.downloadSize)} downloaded · resume to continue`}
              </div>
            </div>
          )}
          {failed && (
            <div className="mt-2.5 text-xs leading-relaxed text-bad">
              Download failed: {progress.error ?? "unknown error"}
            </div>
          )}
        </div>

        <div className="flex shrink-0 flex-wrap items-center justify-end gap-2">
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
            <Button size="sm" variant="primary" disabled={busy} onClick={() => onInstall(model.id)}>
              {busy ? (
                <LoaderCircle className="size-3.5 animate-spin" />
              ) : (
                <Download className="size-3.5" />
              )}
              Install
            </Button>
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
              <button
                type="button"
                aria-label={
                  model.isActive ? "The active model cannot be deleted" : `Delete ${model.displayName}`
                }
                title={
                  model.isActive
                    ? "Activate another model before deleting this one"
                    : `Delete ${model.displayName} from disk`
                }
                disabled={busy || model.isActive}
                onClick={() => onUninstall(model.id)}
                className="focus-ring inline-flex size-8 items-center justify-center rounded-lg text-muted transition-colors hover:bg-bad-soft hover:text-bad disabled:opacity-35 disabled:hover:bg-transparent disabled:hover:text-muted"
              >
                <Trash2 className="size-4" />
              </button>
            </>
          )}
        </div>
      </div>
    </Card>
  );
}
