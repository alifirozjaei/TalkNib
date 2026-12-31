import { OutputModeControl, type OutputMode, type LanguagePair, installedPair } from "./OutputMode";
import { languageName } from "./LanguagePicker";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import {
  Mic,
  Pause,
  Play,
  Square,
  X,
  ShieldAlert,
  Cpu,
  Languages,
  ChevronRight,
  CircleAlert,
} from "lucide-react";
import {
  cancelSession,
  clearNotice,
  microphoneAccess,
  errorMessage,
  pauseSession,
  requestPermissions,
  resumeSession,
  startSessionFromUi,
  stopSession,
} from "../api";
import type { AppSnapshot, DeviceView, LivePreview, Page } from "../types";
import { Card, KeyChips, Button, cx, formatAudioDuration, relativeTime } from "../ui";
import { SessionClock } from "../SessionClock";

interface Props {
  snapshot: AppSnapshot;
  devices: DeviceView[];
  onNavigate: (page: Page, category?: string) => void;
  onNotice: (message: string | null) => void;
  onConfigureTranslation: () => void;
  onSelectMode: (mode: OutputMode, pair: LanguagePair | null) => void;
  pendingMode: OutputMode | null;
  recentPair: LanguagePair | null;
}

function statusHeadline(session: AppSnapshot["session"]) {
  switch (session.state) {
    case "idle":
      return {
        tone: "accent" as const,
        label: "Ready",
        title: "Ready to dictate",
        body: "Focus a text field in any app, then press the shortcut to start and again to finish.",
        showStart: true,
      };
    case "starting":
      return {
        tone: "warn" as const,
        label: "Starting",
        title: "Starting microphone…",
        body: "Getting the microphone ready.",
        showStart: false,
      };
    case "recording":
      return {
        tone: "bad" as const,
        label: session.mode === "live" ? "Live" : "Recording",
        title: session.mode === "live" ? "Listening live…" : "Listening…",
        body:
          session.mode === "live"
            ? `Stable words are typed into ${session.target_app ?? "the focused app"} as you speak. The dimmed preview is not inserted until it becomes final.`
            : `Speak now. When you stop, the transcript is inserted into ${session.target_app ?? "the focused app"}.`,
        showStart: false,
      };
    case "paused":
      return {
        tone: "warn" as const,
        label: "Paused",
        title: "Recording paused",
        body: "Audio is not being sent to the recognizer. Resume to continue, or stop to finish what was captured.",
        showStart: false,
      };
    case "processing":
      return {
        tone: "warn" as const,
        label: "Transcribing",
        title: "Transcribing…",
        body: "Running the final recognition pass.",
        showStart: false,
      };
    case "injecting":
      return {
        tone: "warn" as const,
        label: "Inserting",
        title: "Inserting text…",
        body: "Waiting for the target application to accept the text.",
        showStart: false,
      };
    case "completed":
      return session.text.length > 0
        ? {
            tone: "good" as const,
            label: "Done",
            title: session.injected ? "Text inserted" : "Transcribed",
            body: session.injected
              ? `Inserted ${session.text.length} characters${session.target_app ? ` into ${session.target_app}` : ""}.`
              : "No text was inserted.",
            showStart: true,
          }
        : {
            tone: "neutral" as const,
            label: "Empty",
            title: "No speech detected",
            body: "Check the input level, microphone and model language before retrying.",
            showStart: true,
          };
    case "cancelled":
      return {
        tone: "neutral" as const,
        label: "Cancelled",
        title: "Recording cancelled",
        body: "Nothing further was inserted.",
        showStart: true,
      };
    case "error":
      return {
        tone: "bad" as const,
        label: "Error",
        title: "Dictation failed",
        body: session.message,
        showStart: true,
      };
    default:
      return {
        tone: "accent" as const,
        label: "Ready",
        title: "Ready",
        body: "",
        showStart: true,
      };
  }
}

export function Dashboard({ snapshot, devices, onNavigate, onNotice, onConfigureTranslation, onSelectMode, pendingMode, recentPair }: Props) {
  const session = snapshot.session;
  const [latest, setLatest] = useState<LivePreview | null>(null);
  const liveId =
    (session.state === "recording" || session.state === "paused") && session.mode === "live"
      ? session.session_id
      : null;
  useEffect(() => {
    if (liveId === null) {
      setLatest(null);
      return;
    }
    const off = listen<LivePreview>("talknib://preview", (event) => {
      if (event.payload.session_id === liveId) setLatest(event.payload);
    });
    void off.catch((error) => onNotice(errorMessage(error)));
    return () => {
      void off.then((dispose) => dispose()).catch(() => {});
    };
  }, [liveId, onNotice]);
  const preview =
    latest && latest.session_id === liveId
      ? latest
      : snapshot.preview?.session_id === liveId
        ? snapshot.preview
        : null;

  const [busy, setBusy] = useState(false);

  const recording = session.state === "recording";
  const paused = session.state === "paused";
  const starting = session.state === "starting";
  const counting = recording || paused;

  const activeModel = snapshot.models.find((m) => m.id === snapshot.settings.activeModel) ?? null;
  const modelReady =
    activeModel !== null &&
    (activeModel.state === "installed" || activeModel.state === "update_available");
  const micBlocked = snapshot.microphonePermission === "denied" || snapshot.microphonePermission === "restricted";
  const info = statusHeadline(session);
  const pair = installedPair(snapshot, recentPair);
  const translating = !!snapshot.settings.translationTarget;

  const selectedDevice = snapshot.settings.inputDevice
    ? devices.find((d) => d.id === snapshot.settings.inputDevice)
    : devices.find((d) => d.isDefault);
  const microphoneLabel = selectedDevice
    ? selectedDevice.name
    : snapshot.settings.inputDevice
      ? "Selected microphone (not connected)"
      : "System default";

  async function begin() {
    if (busy) return;
    if (!modelReady) {
      onNotice("Install and activate a model on the Models page before dictating.");
      return;
    }
    setBusy(true);
    try {
      await startSessionFromUi();
    } catch (error) {
      onNotice(errorMessage(error));
    } finally {
      setBusy(false);
    }
  }

  async function run(action: () => Promise<unknown>) {
    try {
      await action();
    } catch (error) {
      onNotice(errorMessage(error));
    }
  }

  const last = snapshot.lastTranscription;
  const manual = snapshot.injector.name === "linux-manual";
  const needsModel = info.showStart && !modelReady;
  const mode = counting ? session.mode : snapshot.settings.recognitionMode;
  const permission = snapshot.injector.permissions;
  const needsAccess = permission !== "granted" && permission !== "not_required";
  const details = [
    { icon: Mic, title: "Microphone", value: microphoneLabel, page: "settings" },
    {
      icon: Cpu,
      title: "Recognition model",
      value: activeModel?.displayName ?? "Select a model",
      page: "models",
    },
    {
      icon: Languages,
      title: "Spoken language",
      value: snapshot.settings.language ? languageName(snapshot.settings.language) : "Automatic",
      page: "settings",
    },
  ] as const;

  return (
    <div className="space-y-6">
      <h1>Dashboard</h1>
      {snapshot.notice && (
        <div
          role="alert"
          className="flex items-start gap-3 rounded-lg bg-warn-soft p-3 text-sm text-warn"
        >
          <span className="flex-1">{snapshot.notice}</span>
          <button aria-label="Dismiss notice" onClick={() => void run(clearNotice)}>
            <X className="size-4" />
          </button>
        </div>
      )}
      {micBlocked && (
        <div role="alert" className="flex flex-wrap items-center gap-3 rounded-lg bg-warn-soft p-3 text-sm text-warn">
          <span className="min-w-52 flex-1">
            Microphone access is blocked. Enable TalkNib in System Settings → Privacy &amp; Security → Microphone, then reopen the app.
          </span>
          <Button size="sm" onClick={() => void run(microphoneAccess)}>
            Open Microphone settings
          </Button>
        </div>
      )}
      <Card className="glass dictation-panel">
        <OutputModeControl
          snapshot={snapshot}
          disabled={!info.showStart || busy}
          pending={pendingMode}
          pair={pair}
          onSelect={(next) => onSelectMode(next, pair)}
          onConfigure={onConfigureTranslation}
        />
        <div className="flex flex-wrap items-center gap-5 p-6">
          <div
            className={cx(
              "mic-lens flex size-14 shrink-0 items-center justify-center rounded-full",
              recording && "is-recording",
            )}
          >
            <img src="/microphone.png" alt="" className="h-9 w-auto" />
          </div>
          <div className="min-w-52 flex-1">
            <h2 role="status" aria-atomic="true" className="flex items-center gap-3">
              {needsModel && session.state !== "error"
                ? "Choose a recognition model"
                : translating && session.state === "idle" ? "Ready to translate" : info.title}
            </h2>
            {counting && <SessionClock start={session.started_at_ms} running={recording} />}
            <p className="mt-1 max-w-lg text-sm leading-relaxed text-muted">
              {needsModel && session.state !== "error"
                ? "Install a local model for the languages you speak."
                : manual && info.showStart && session.state !== "error"
                  ? "Use Start and Stop here, then copy your transcript below. Automatic insertion requires X11."
                  : translating && session.state === "recording"
                    ? "Speak in " + languageName(snapshot.settings.language ?? "") + ". TalkNib will type in " +
                      languageName(snapshot.settings.translationTarget ?? "") + " when you stop."
                    : info.body}
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {needsModel ? (
              <Button variant="primary" onClick={() => onNavigate("models")}>
                Choose model
              </Button>
            ) : info.showStart ? (
              <Button
                variant="primary"
                disabled={busy || !!pendingMode || snapshot.engine.state === "loading"}
                onClick={() => void begin()}
              >
                <Mic className="size-4" />
                {translating ? "Start translation" : "Start dictation"}
              </Button>
            ) : counting ? (
              <>
                <Button variant="primary" onClick={() => void run(stopSession)}>
                  <Square className="size-3.5 fill-current" />
                  Stop
                </Button>
                <Button onClick={() => void run(paused ? resumeSession : pauseSession)}>
                  {paused ? <Play className="size-4" /> : <Pause className="size-4" />}
                  {paused ? "Resume" : "Pause"}
                </Button>
              </>
            ) : null}
            {(counting || starting) && (
              <Button variant="ghost" onClick={() => void run(cancelSession)}>
                Cancel
              </Button>
            )}
          </div>
        </div>
        {counting && mode === "live" && (
          <div className="border-t border-line p-5 text-sm">
            <div className="mb-2 text-xs text-muted">Live preview</div>
            <div
              dir="auto"
              lang={preview?.language ?? undefined}
              className="max-h-32 overflow-auto whitespace-pre-wrap leading-relaxed"
            >
              {preview?.committed}
              <span className="text-muted">{preview?.pending}</span>
              {!preview?.committed && !preview?.pending && "Waiting for speech…"}
            </div>
          </div>
        )}
        {session.state === "error" && session.text && (
          <p className="px-6 pb-3 select-text" dir="auto">
            {session.text}
          </p>
        )}
        <div className="flex flex-wrap items-center gap-2 border-t border-line px-6 py-3 text-xs text-muted">
          {snapshot.hotkey.registered ? (
            <>
              <span>Toggle dictation</span>
              <KeyChips accelerator={snapshot.settings.hotkey} size="sm" />
            </>
          ) : (
            <span className="text-warn">{snapshot.hotkey.error ?? "Shortcut unavailable"}</span>
          )}
          {snapshot.settings.shortcuts.hold && (
            <>
              <span>Hold to talk</span>
              <KeyChips accelerator={snapshot.settings.shortcuts.hold} size="sm" />
            </>
          )}
          <button className="ms-auto hover:text-ink" onClick={() => onNavigate("shortcuts")}>
            Edit shortcuts
          </button>
        </div>
      </Card>
      {snapshot.engine.error && (
        <p role="alert" className="flex items-center gap-2 text-sm text-bad">
          <CircleAlert className="size-4" />
          {snapshot.engine.error}
        </p>
      )}
      {needsAccess && (
        <div className="flex items-center gap-3 text-sm text-warn">
          <ShieldAlert className="size-4" /> Allow access to type into other apps.
          <Button size="sm" onClick={() => void run(requestPermissions)}>
            Request access
          </Button>
        </div>
      )}
      <section>
        <h2 className="mb-3">Dictation settings</h2>
        <Card className="divide-y divide-line">
          {details.map(({ icon: Icon, title, value, page }) => (
            <button
              key={title}
              className="flex w-full items-center gap-3 px-4 py-3 text-sm hover:bg-surface-2"
              onClick={() => onNavigate(page)}
            >
              <Icon className="size-4 shrink-0 text-muted" />
              {title}
              <bdi className="ms-auto max-w-[60%] truncate text-muted">{value}</bdi>
              <ChevronRight className="size-4 text-muted" />
            </button>
          ))}
        </Card>
      </section>
      <section>
        <div className="mb-3 flex items-center justify-between">
          <h2>Last transcription</h2>
          <button className="text-xs text-muted hover:text-ink" onClick={() => onNavigate("history")}>
            View history
          </button>
        </div>
        {last ? (
          <Card className="space-y-2 p-4">
            <p dir="auto" className="max-h-44 select-text overflow-auto whitespace-pre-wrap leading-relaxed">
              {last.text}
            </p>
            {manual && (
              <Button
                size="sm"
                onClick={() => {
                  void navigator.clipboard.writeText(last.text).then(
                    () => onNotice("Transcription copied."),
                    () => onNotice("Select the transcription and press Ctrl+C to copy it."),
                  );
                }}
              >
                Copy transcription
              </Button>
            )}
            <div className="flex flex-wrap gap-3 text-xs text-muted">
              <time dateTime={new Date(last.atMs).toISOString()}>{relativeTime(last.atMs)}</time>
              <span>{formatAudioDuration(last.audioMs)}</span>
              <bdi>{last.modelId}</bdi>
              <span>
                {last.injected ? (last.method === "clipboard" ? "Pasted" : "Inserted") : "Not inserted"}
              </span>
            </div>
            {last.warnings.map((w, i) => (
              <p key={i} className="text-xs text-warn">
                {w}
              </p>
            ))}
          </Card>
        ) : (
          <p className="border-t border-line py-4 text-sm text-muted">
            Your next transcription will appear here.
          </p>
        )}
      </section>
    </div>
  );
}
