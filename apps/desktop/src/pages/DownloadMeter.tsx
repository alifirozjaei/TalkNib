import type { DownloadProgress } from "../types";
import { formatBytes } from "../ui";

export function DownloadMeter({ label, progress, paused = false }: {
  label: string;
  paused?: boolean;
  progress?: Pick<DownloadProgress, "total" | "downloaded" | "phase">;
}) {
  if (!progress || !progress.total || (!paused && !["downloading", "verifying", "installing"].includes(progress.phase))) {
    return null;
  }
  const percent = Math.min(100, Math.max(0, progress.downloaded / progress.total * 100));
  const amount = formatBytes(progress.downloaded) + " of " + formatBytes(progress.total);
  const phase = paused ? " · Paused" : progress.phase === "verifying" ? " · Verifying checksum…" :
    progress.phase === "installing" ? " · Installing…" : "";

  return (
    <div className="mt-3 w-full">
      <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2 text-xs tabular-nums">
        <span className="text-muted">{amount}{phase}</span>
        <span className="font-semibold text-accent">{Math.floor(percent)}%</span>
      </div>
      <div
        role="progressbar"
        aria-label={label}
        aria-valuenow={Math.floor(percent)}
        aria-valuetext={amount + phase}
        className="h-1.5 overflow-hidden rounded-full bg-surface-2"
      >
        <div className={"h-full rounded-full transition-[width] duration-100 motion-reduce:transition-none " + (paused ? "bg-warn" : "bg-accent")}
          style={{ width: percent + "%" }} />
      </div>
    </div>
  );
}
