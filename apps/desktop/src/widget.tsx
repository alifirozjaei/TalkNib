import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Check, LoaderCircle, Pause, Play, Square, X } from "lucide-react";
import type { AppSnapshot, LivePreview } from "./types";
import { SessionClock } from "./SessionClock";
import { cx } from "./ui";
import "./styles.css";
import "./widget.css";

/**
 * The floating recording widget. It is a separate borderless, always-on-top,
 * non-focusable window; the Rust side shows it when a session becomes active
 * and hides it ~1.7 s after the session ends.
 *
 * Controls: Pause / Resume, Stop (finish) and Cancel. Buttons call the same
 * commands as the main window; the widget never captures keyboard focus.
 */
import { InputMeter, type InputLevel } from "./InputMeter";

type WidgetState = Pick<AppSnapshot, "session" | "preview"> & {
  settings: { showWidget: boolean; model?: string; language?: string };
  inputLevel?: InputLevel | null;
};

function Widget() {
  const [snapshot, setSnapshot] = useState<WidgetState | null>(null);
  const [update, setPreview] = useState<LivePreview | null>(null);
  const [failure, setFailure] = useState("");

  useEffect(() => {
    let disposed = false;
    const unlisteners: UnlistenFn[] = [];
    let received = false;
    function track(off: UnlistenFn) {
      if (disposed) off();
      else unlisteners.push(off);
    }
    void (async () => {
      try {
        track(
          await listen<WidgetState>("talknib://widget-state", (event) => {
            if (disposed) return;
            setFailure("");
            received = true;
            setSnapshot(event.payload);
            setPreview(event.payload.settings.showWidget ? event.payload.preview : null);
          }),
        );
        track(
          await listen<LivePreview>("talknib://preview", (event) => {
            if (!disposed) setPreview(event.payload);
          }),
        );
        if (disposed || received) return;
        const initial = await invoke<WidgetState>("get_widget_state");
        if (!disposed && !received) {
          setSnapshot(initial);
          setPreview(initial.preview);
        }
      } catch (error) {
        if (!disposed) setFailure(String(error));
      }
    })();
    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, []);

  const session = snapshot?.session;
  const preview =
    session && session.state !== "idle" && update?.session_id === session.session_id ? update : null;
  if (!snapshot?.settings.showWidget || !session) {
    return failure ? (
      <div role="alert" className="glass rounded-lg p-3 text-sm text-bad">
        {failure}
      </div>
    ) : null;
  }

  const run = (command: string) => {
    setFailure("");
    void invoke(command).catch((e) => setFailure(String(e)));
  };

  const listening = session.state === "recording" || session.state === "paused";
  const model = snapshot.settings.model;
  const language = preview?.language || snapshot.settings.language;
  const audio = snapshot.inputLevel;
  let icon: React.ReactNode;
  let title: string;
  let tone: "rec" | "warn" | "accent" | "good" | "neutral" = "neutral";
  let primaryText = "";
  let secondaryText = "";
  let controls: React.ReactNode = null;

  const committed = preview?.committed ?? "";
  const pending = preview?.pending ?? "";
  const hasPreview = committed.length > 0 || pending.length > 0;

  switch (session.state) {
    case "starting":
      tone = "warn";
      icon = <LoaderCircle className="size-5 motion-safe:animate-spin" />;
      title = "Starting microphone…";
      secondaryText = "Preparing audio capture";
      break;
    case "recording": {
      const live = session.mode === "live";
      tone = "rec";
      icon = <img src="/microphone.png" alt="" className="pointer-events-none h-6 w-auto" />;
      title = live ? "Listening live…" : "Listening…";

      if (live && hasPreview) {
        primaryText = committed;
        secondaryText = pending;
      } else {
        secondaryText = live
          ? "Waiting for speech — committed words appear here"
          : "Speak now — the transcript is inserted when you stop";
      }
      controls = (
        <>
          <WidgetButton label="Pause" onClick={() => run("pause_session")}>
            <Pause className="size-4" />
          </WidgetButton>
          <WidgetButton label="Stop and finish" primary onClick={() => run("stop_session")}>
            <Square className="size-3.5 fill-current" />
          </WidgetButton>
          <WidgetButton label="Cancel" onClick={() => run("cancel_session")}>
            <X className="size-4" />
          </WidgetButton>
        </>
      );
      break;
    }
    case "paused":
      tone = "warn";
      icon = <Pause className="size-5" />;
      title = "Paused";

      if (hasPreview) {
        primaryText = committed;
        secondaryText = pending;
      } else {
        secondaryText = "Microphone audio is not being recognized";
      }
      controls = (
        <>
          <WidgetButton label="Resume" primary onClick={() => run("resume_session")}>
            <Play className="size-4" />
          </WidgetButton>
          <WidgetButton label="Stop and finish" onClick={() => run("stop_session")}>
            <Square className="size-3.5 fill-current" />
          </WidgetButton>
          <WidgetButton label="Cancel" onClick={() => run("cancel_session")}>
            <X className="size-4" />
          </WidgetButton>
        </>
      );
      break;
    case "processing":
      tone = "warn";
      icon = <LoaderCircle className="size-5 motion-safe:animate-spin" />;
      title = "Transcribing…";
      secondaryText = "Running the final recognition pass";
      break;
    case "injecting":
      tone = "warn";
      icon = <LoaderCircle className="size-5 motion-safe:animate-spin" />;
      title = "Inserting text…";
      secondaryText = session.target_app ? `Into ${session.target_app}` : "";
      break;
    case "completed": {
      if (session.text.length === 0) {
        tone = "warn";
        icon = <AlertTriangle className="size-5" />;
        if (session.audio_ms === 0 || (!audio && session.audio_ms > 300)) {
          title = "No microphone data";
          secondaryText = "Check your input device and microphone access.";
        } else if (audio && audio.loudestDb < -54) {
          title = "Microphone too quiet";
          secondaryText = "Check the selected input, mute switch and input volume.";
        } else if (session.audio_ms < 500) {
          title = "Recording too short";
          secondaryText = "Wait for the input meter, then say a full phrase.";
        } else {
          title = "No speech recognized";
          secondaryText = "Check the model language and try speaking closer to the mic.";
        }
      } else {
        tone = "good";
        icon = <Check className="size-5" />;
        title = session.injected ? "Text inserted" : "Transcribed";
        primaryText = session.text.length > 90 ? `${session.text.slice(0, 90)}…` : session.text;
      }
      break;
    }
    case "cancelled":
      tone = "neutral";
      icon = <X className="size-5" />;
      title = "Recording cancelled";
      secondaryText = "Nothing further was inserted";
      break;
    case "error":
      tone = "accent";
      icon = <AlertTriangle className="size-5" />;
      title = /microphone|audio input/i.test(session.message) ? "Microphone unavailable" : "Dictation failed";
      secondaryText = session.message;
      break;
    default:
      tone = "neutral";
      icon = <img src="/microphone.png" alt="" className="pointer-events-none h-6 w-auto" />;
      title = "TalkNib";
  }

  const toneClasses: Record<string, string> = {
    warn: "bg-warn-soft text-warn",
    accent: "bg-bad-soft text-bad",
    good: "bg-good-soft text-good",
    neutral: "bg-surface-2 text-muted",
  };



  return (
    <div className="flex h-screen w-screen items-stretch bg-transparent p-2">
      <div data-tauri-drag-region className="flex w-full flex-col justify-center gap-2 glass recording-widget px-3 py-2">
        <div data-tauri-drag-region className="flex min-h-0 items-center gap-3">
        <div
          data-tauri-drag-region
          className={cx(
            "flex size-9 shrink-0 items-center justify-center rounded-full",
            session.state === "recording" || session.state === "idle"
              ? "mic-lens"
              : toneClasses[tone],
          )}
        >
          {icon}
        </div>

        <div data-tauri-drag-region className="min-w-0 flex-1">
          <div data-tauri-drag-region className="flex items-center gap-2">
            <span
              data-tauri-drag-region
              role="status"
              className="min-w-0 truncate text-[13px] font-semibold tracking-tight"
            >
              {title}
            </span>
            {(session.state === "recording" || session.state === "paused") && (
              <SessionClock start={session.started_at_ms} running={session.state === "recording"} />
            )}
            {listening && language && (
              <span className="shrink-0 rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[10px] uppercase text-muted">
                {language}
              </span>
            )}
            {listening && model && model.toLowerCase() !== language?.toLowerCase() && (
              <span className="min-w-0 truncate text-[11px] text-muted">{model}</span>
            )}
          </div>
          <div
            data-tauri-drag-region
            dir="auto"
            lang={preview?.language ?? undefined}
            className={cx("mt-0.5 text-[13px] leading-snug text-muted", listening ? "line-clamp-2" : "line-clamp-4")}
          >
            {failure ? (
              <span role="alert" className="text-bad">
                {failure}
              </span>
            ) : hasPreview && (session.state === "recording" || session.state === "paused") ? (
              <>
                <span className="text-ink">{primaryText}</span>
                <span className="text-muted">{secondaryText}</span>
              </>
            ) : primaryText ? (
              <span className="text-ink">{primaryText}</span>
            ) : (
              secondaryText
            )}
          </div>
        </div>

        {controls && <div className="flex shrink-0 items-center gap-1">{controls}</div>}
        </div>
        {listening && (
          <InputMeter
            key={session.session_id}
            sessionId={session.session_id}
            paused={session.state === "paused"}
            initial={audio}
          />
        )}
      </div>
    </div>
  );
}

function WidgetButton({
  label,
  primary,
  onClick,
  children,
}: {
  label: string;
  primary?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onClick={onClick}
      className={cx(
        "focus-ring inline-flex size-8 items-center justify-center rounded-full border transition-colors",
        primary
          ? "border-transparent bg-accent text-accent-ink hover:brightness-110"
          : "border-line bg-surface-2 text-ink hover:bg-surface",
      )}
    >
      {children}
    </button>
  );
}

createRoot(document.getElementById("root") as HTMLElement).render(
  <StrictMode>
    <Widget />
  </StrictMode>,
);
