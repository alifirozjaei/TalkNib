import type { ReactNode } from "react";

export function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(" ");
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(unit === 0 || value >= 100 ? 0 : 1)} ${units[unit]}`;
}

export function isMac(): boolean {
  if (typeof navigator === "undefined") return false;
  const platform =
    (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform ??
    navigator.platform ??
    "";
  return /mac/i.test(platform) || /Mac OS X/.test(navigator.userAgent);
}

/** Split a Tauri accelerator ("CommandOrControl+Shift+Space") into display keys. */
export function acceleratorKeys(accelerator: string, mac = isMac()): string[] {
  const keys = accelerator
    .split("+")
    .map((part) => part.trim())
    .filter(Boolean);
  const out: string[] = [];
  for (const raw of keys) {
    const lower = raw.toLowerCase();
    if (lower === "commandorcontrol" || lower === "cmdorctrl" || lower === "commandorctrl") {
      out.push(mac ? "⌘" : "Ctrl");
    } else if (["command", "cmd", "super", "meta"].includes(lower)) {
      out.push(mac ? "⌘" : "Win");
    } else if (lower === "control" || lower === "ctrl") {
      out.push(mac ? "⌃" : "Ctrl");
    } else if (lower === "shift") {
      out.push(mac ? "⇧" : "Shift");
    } else if (lower === "alt" || lower === "option") {
      out.push(mac ? "⌥" : "Alt");
    } else if (lower === "space") {
      out.push("Space");
    } else if (lower === "arrowup") {
      out.push("↑");
    } else if (lower === "arrowdown") {
      out.push("↓");
    } else if (lower === "arrowleft") {
      out.push("←");
    } else if (lower === "arrowright") {
      out.push("→");
    } else if (lower === "enter" || lower === "return") {
      out.push("↩");
    } else if (lower === "backquote") {
      out.push("`");
    } else if (lower === "minus") {
      out.push("-");
    } else if (lower === "equal") {
      out.push("=");
    } else if (lower === "comma") {
      out.push(",");
    } else if (lower === "period") {
      out.push(".");
    } else if (lower === "slash") {
      out.push("/");
    } else if (lower === "backslash") {
      out.push("\\");
    } else if (lower === "semicolon") {
      out.push(";");
    } else if (lower === "quote") {
      out.push("'");
    } else if (/^key[a-z]$/.test(lower)) {
      out.push(lower.slice(3).toUpperCase());
    } else if (/^digit[0-9]$/.test(lower)) {
      out.push(lower.slice(5));
    } else if (/^f([1-9]|1[0-9]|2[0-4])$/.test(lower)) {
      out.push(lower.toUpperCase());
    } else {
      out.push(raw.length === 1 ? raw.toUpperCase() : raw[0].toUpperCase() + raw.slice(1));
    }
  }
  return out;
}

export function KeyChips({ accelerator, size = "md" }: { accelerator: string; size?: "sm" | "md" }) {
  const keys = acceleratorKeys(accelerator);
  return (
    <span className="inline-flex items-center gap-1 align-middle" dir="ltr" aria-label={accelerator}>
      {keys.map((key, index) => (
        <kbd
          key={`${key}-${index}`}
          className={cx(
            "inline-flex items-center justify-center rounded-md border border-line bg-surface-2 font-medium text-ink shadow-[0_1px_0_var(--line)]",
            size === "sm" ? "h-5 min-w-5 px-1.5 text-[11px]" : "h-7 min-w-7 px-2 text-xs",
          )}
        >
          {key}
        </kbd>
      ))}
    </span>
  );
}

export function relativeTime(atMs: number): string {
  const diff = Math.max(0, Date.now() - atMs);
  if (diff < 60_000) return "just now";
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} min ago`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} h ago`;
  return new Date(atMs).toLocaleDateString();
}

export function formatDuration(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${s.toString().padStart(2, "0")}`;
}

export function formatAudioDuration(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}

// ---------------------------------------------------------------------------
// Small presentational primitives
// ---------------------------------------------------------------------------

export function Card({ className, children }: { className?: string; children: ReactNode }) {
  return (
    <section className={cx("rounded-xl border border-line bg-surface", className)}>{children}</section>
  );
}

type Tone = "neutral" | "good" | "warn" | "bad" | "accent";

const toneClasses: Record<Tone, string> = {
  neutral: "bg-surface-2 text-muted border-line",
  good: "bg-good-soft text-good border-transparent",
  warn: "bg-warn-soft text-warn border-transparent",
  bad: "bg-bad-soft text-bad border-transparent",
  accent: "bg-accent-soft text-accent border-transparent",
};

export function Badge({
  tone = "neutral",
  children,
  className,
}: {
  tone?: Tone;
  children: ReactNode;
  className?: string;
}) {
  return (
    <span
      className={cx(
        "inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11px] font-semibold tracking-wide",
        toneClasses[tone],
        className,
      )}
    >
      {children}
    </span>
  );
}

type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";

const buttonVariants: Record<ButtonVariant, string> = {
  primary: "bg-accent text-accent-ink hover:brightness-105 border-transparent",
  secondary: "bg-surface text-ink border-line hover:bg-surface-2",
  ghost: "bg-transparent text-muted border-transparent hover:bg-surface-2 hover:text-ink",
  danger: "bg-transparent text-bad border-transparent hover:bg-bad-soft",
};

export function Button({
  variant = "secondary",
  size = "md",
  className,
  children,
  ...rest
}: React.ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: ButtonVariant;
  size?: "sm" | "md" | "lg";
}) {
  return (
    <button
      {...rest}
      className={cx(
        "focus-ring inline-flex items-center justify-center gap-2 rounded-lg border font-medium transition-[background,filter,color] duration-150 disabled:opacity-55",
        size === "sm" && "h-8 px-3 text-xs",
        size === "md" && "h-9 px-4 text-sm",
        size === "lg" && "h-12 px-5 text-base",
        buttonVariants[variant],
        className,
      )}
    >
      {children}
    </button>
  );
}

export function Toggle({
  checked,
  onChange,
  disabled,
  label,
  description,
}: {
  checked: boolean;
  onChange: (value: boolean) => void;
  disabled?: boolean;
  label: string;
  description?: string;
}) {
  return (
    <div className="flex items-start justify-between gap-4">
      <div>
        <div className="text-sm font-medium text-ink">{label}</div>
        {description && <div className="mt-0.5 text-xs text-muted">{description}</div>}
      </div>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        aria-label={label}
        disabled={disabled}
        onClick={() => onChange(!checked)}
        className={cx(
          "focus-ring relative mt-0.5 h-6 w-11 shrink-0 rounded-full border transition-colors duration-150 disabled:opacity-55",
          checked ? "border-transparent bg-accent" : "border-line bg-surface-2",
        )}
      >
        <span
          className={cx(
            "absolute left-0 top-0.5 h-[18px] w-[18px] rounded-full bg-ink shadow transition-transform duration-150",
            checked ? "translate-x-[22px]" : "translate-x-0.5",
          )}
        />
      </button>
    </div>
  );
}

export function Field({
  label,
  hint,
  children,
  htmlFor,
}: {
  label: string;
  hint?: ReactNode;
  children: ReactNode;
  htmlFor?: string;
}) {
  return (
    <div className="space-y-1.5">
      <label htmlFor={htmlFor} className="block text-sm font-medium text-ink">
        {label}
      </label>
      {children}
      {hint && <div className="text-xs leading-relaxed text-muted">{hint}</div>}
    </div>
  );
}

export const inputClass =
  "focus-ring h-9 w-full rounded-lg border border-line bg-surface-2 px-3 text-sm text-ink placeholder:text-muted/70";

export const selectClass =
  "focus-ring h-9 w-full rounded-lg border border-line bg-surface-2 px-3 pr-8 text-sm text-ink";
