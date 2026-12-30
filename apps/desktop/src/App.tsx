import type { LanguagePair, OutputMode } from "./pages/OutputMode";
import { History as HistoryIcon, BookOpen, Keyboard, Info } from "lucide-react";
import { About, Dictionary, History } from "./pages/Library";
import { Shortcuts } from "./pages/Shortcuts";
import { bindings, localAction } from "./shortcuts";
import type { LastTranscription } from "./types";
import { useCallback, useEffect, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Boxes, LayoutDashboard, LoaderCircle, Settings2, TriangleAlert, X } from "lucide-react";
import * as api from "./api";
import type { AppSnapshot, DeviceView, DownloadProgress, Page } from "./types";
import { Dashboard } from "./pages/Dashboard";
import { Models } from "./pages/Models";
import { Settings } from "./pages/Settings";
import { cx } from "./ui";

const NAV: Array<{ id: Page; label: string; icon: typeof LayoutDashboard }> = [
  { id: "dashboard", label: "Dashboard", icon: LayoutDashboard },
  { id: "history", label: "History", icon: HistoryIcon },
  { id: "dictionary", label: "Dictionary", icon: BookOpen },
  { id: "models", label: "Models", icon: Boxes },
  { id: "shortcuts", label: "Shortcuts", icon: Keyboard },
  { id: "settings", label: "Settings", icon: Settings2 },
  { id: "about", label: "About", icon: Info },
];

export default function App() {
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [pendingMode, setPendingMode] = useState<OutputMode | null>(null);
  const [openTranslation, setOpenTranslation] = useState(false);
  const recentPair = useRef<LanguagePair | null>(null);
  useEffect(() => {
    const settings = snapshot?.settings;
    if (settings?.language && settings.translationTarget) {
      recentPair.current = { language: settings.language, translationTarget: settings.translationTarget };
    }
  }, [snapshot?.settings.language, snapshot?.settings.translationTarget]);

  const [page, setPage] = useState<Page>("dashboard");
  const [settingsSection, setSettingsSection] = useState("Voice");
  const [progress, setProgress] = useState<Record<string, DownloadProgress>>({});
  const [devices, setDevices] = useState<DeviceView[]>([]);
  const deviceRequest = useRef(0);
  const [devicesError, setDevicesError] = useState<string | null>(null);
  const [busyModel, setBusyModel] = useState<string | null>(null);
  const [localError, setLocalError] = useState<string | null>(null);
  const [shortcutResult, setShortcutResult] = useState("");

  const [fatal, setFatal] = useState<string | null>(null);

  const [remember, setRemember] = useState(false);
  const [history, setHistory] = useState<LastTranscription[]>([]);
  const seenResult = useRef<number | null>(null);
  const main = useRef<HTMLElement>(null);
  const removeDialog = useRef<HTMLDialogElement>(null);
  const [removing, setRemoving] = useState<string | null>(null);
  const [pendingPage, setPendingPage] = useState<Page | null>(null);
  const leaveDialog = useRef<HTMLDialogElement>(null);
  const navigate = useCallback(
    (target: Page, section = "Voice") => {
      if (target === page) return;
      if (target === "models") setOpenTranslation(section === "Translation");
      if (target === "settings") setSettingsSection(section);
      if (main.current?.querySelector("[data-unsaved]")) {
        setPendingPage(target);
        leaveDialog.current?.showModal();
        return;
      }
      setShortcutResult("");
      setPage(target);
    },
    [page],
  );

  const selectMode = useCallback(async (mode: OutputMode, pair: LanguagePair | null) => {
    if (!snapshot || pendingMode) return;
    const direction = mode === "translate" ? pair : null;
    if (mode === "translate" && !direction) {
      navigate("models", "Translation");
      return;
    }
    if (["starting", "recording", "paused", "processing", "injecting"].includes(snapshot.session.state))
      return setLocalError("Finish dictation before changing the output mode.");
    setPendingMode(mode);
    setLocalError(null);
    try {
      const updated = await api.updateSettings({
        ...snapshot.settings,
        recognitionMode: mode === "live" ? "live" : "final",
        translationTarget: direction?.translationTarget ?? null,
        language: direction?.language ?? snapshot.settings.language,
      });
      setSnapshot(updated);
      setShortcutResult(page === "dashboard" ? "" :
        mode === "live" ? "Live typing selected. Translation off." : "Dictation selected. Translation off.");
    } catch (error) {
      setLocalError(api.errorMessage(error));
    } finally {
      setPendingMode(null);
    }
  }, [snapshot, pendingMode, navigate, page]);

  const last = snapshot?.lastTranscription;
  useEffect(() => {
    if (!last?.text || seenResult.current === last.atMs) return;
    seenResult.current = last.atMs;
    if (!remember) return;
    setHistory((items) => [last, ...items].slice(0, 20));
  }, [last, remember]);

  useEffect(() => {
    const node = main.current;
    if (node) {
      node.scrollTop = 0;
      node.focus({ preventScroll: true });
    }
  }, [page]);

  useEffect(() => {
    if (!snapshot) return;
    const { settings, lastTranscription } = snapshot;
    const shortcuts = bindings(settings);
    function handle(event: KeyboardEvent) {
      if (
        event.isComposing ||
        document.querySelector("dialog[open]") ||
        event.defaultPrevented ||
        event.repeat ||
        (event.target instanceof HTMLElement &&
          (event.target.isContentEditable || event.target.matches("input,textarea,select")))
      )
        return;
      const action = localAction(shortcuts, event);
      if (!action) return;
      event.preventDefault();
      if (action === "copy") {
        if (!lastTranscription?.text) return setLocalError("There is no transcription to copy.");
        void Promise.resolve()
          .then(() => navigator.clipboard.writeText(lastTranscription.text))
          .then(() => setShortcutResult("Last transcription copied."))
          .catch((error) => setLocalError(api.errorMessage(error)));
      } else if (action === "mode") {
        if (
          (page === "settings" || page === "shortcuts") &&
          main.current?.querySelector("[data-unsaved]")
        )
          return setLocalError("Save or revert your settings before switching modes.");
        void selectMode(settings.recognitionMode === "live" ? "final" : "live", null);
      } else {
        const target = NAV.find((item) => item.id === action);
        if (target) navigate(target.id);
      }
    }
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, [snapshot, page, navigate, selectMode]);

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
          await listen<AppSnapshot>("talknib://snapshot", (event) => {
            if (disposed) return;
            received = true;
            setSnapshot(event.payload);
          }),
        );
        track(
          await listen<DownloadProgress>("talknib://download-progress", (event) => {
            if (disposed) return;
            const update = event.payload;
            setProgress((previous) => {
              const next = { ...previous };
              if (
                update.phase === "installed" ||
                update.phase === "paused" ||
                update.phase === "cancelled" ||
                (update.phase === "failed" && update.id.startsWith("translation:"))
              ) {
                delete next[update.id];
              } else {
                next[update.id] = update;
              }
              return next;
            });
          }),
        );
        if (disposed || received) return;
        const initial = await api.getSnapshot();
        if (!disposed && !received) {
          setSnapshot(initial);
        }
      } catch (error) {
        if (!disposed) setFatal(api.errorMessage(error));
      }
    })();
    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, []);

  // The user can change microphone authorization in System Settings while away.
  useEffect(() => {
    if (!snapshot?.microphonePermission || snapshot.microphonePermission === "granted") return;
    function refreshPermission() {
      void api.getSnapshot().then(setSnapshot).catch((e) => setLocalError(api.errorMessage(e)));
    }
    window.addEventListener("focus", refreshPermission);
    return () => window.removeEventListener("focus", refreshPermission);
  }, [snapshot?.microphonePermission]);

  const refreshDevices = useCallback(() => {
    const request = ++deviceRequest.current;
    api
      .listDevices()
      .then((list) => {
        if (request !== deviceRequest.current) return;
        setDevices(list);
        setDevicesError(null);
      })
      .catch((error) => {
        if (request === deviceRequest.current) setDevicesError(api.errorMessage(error));
      });
  }, []);

  useEffect(() => {
    if (page !== "settings" && page !== "dashboard") return;
    // Defer one task so a development Strict Mode probe cannot start a second device scan.
    const handle = window.setTimeout(refreshDevices, 0);
    return () => window.clearTimeout(handle);
  }, [refreshDevices, page]);

  const notify = useCallback((message: string | null) => setLocalError(message), []);

  const runModelAction = useCallback(async (modelId: string, action: () => Promise<unknown>) => {
    setBusyModel(modelId);
    setLocalError(null);
    try {
      await action();
    } catch (error) {
      setLocalError(api.errorMessage(error));
      setProgress((previous) => {
        if (!previous[modelId] || previous[modelId].phase !== "downloading") return previous;
        const next = { ...previous };
        delete next[modelId];
        return next;
      });
    } finally {
      setBusyModel((current) => (current === modelId ? null : current));
    }
  }, []);

  if (fatal) {
    return (
      <div role="alert" className="flex h-full items-center justify-center p-8 text-center">
        <div className="max-w-md space-y-2">
          <TriangleAlert className="mx-auto size-8 text-bad" />
          <h1 className="text-lg font-semibold">TalkNib could not start</h1>
          <p className="text-sm leading-relaxed text-muted">{fatal}</p>
          <button className="focus-ring text-sm text-accent" onClick={() => location.reload()}>
            Retry
          </button>
        </div>
      </div>
    );
  }

  if (!snapshot) {
    return (
      <div className="flex h-full items-center justify-center gap-2 text-sm text-muted">
        <LoaderCircle className="size-4 animate-spin" /> Loading TalkNib…
      </div>
    );
  }

  const configureTranslation = () => navigate("models", "Translation");

  const activeModel = snapshot.models.find((m) => m.id === snapshot.settings.activeModel) ?? null;
  const engineTone =
    snapshot.engine.state === "loaded"
      ? "bg-good"
      : snapshot.engine.state === "loading"
        ? "bg-warn"
        : snapshot.engine.state === "error"
          ? "bg-bad"
          : "bg-muted/50";
  const engineLabel =
    snapshot.engine.state === "loaded"
      ? "Engine ready"
      : snapshot.engine.state === "loading"
        ? "Loading model…"
        : snapshot.engine.state === "error"
          ? "Engine error"
          : "No model loaded";

  async function install(modelId: string) {
    const model = snapshot?.models.find((m) => m.id === modelId);
    setProgress((previous) => ({
      ...previous,
      [modelId]: {
        id: modelId,
        phase: "downloading",
        downloaded: model?.downloadedBytes ?? 0,
        total: model?.downloadSize ?? 0,
        percent:
          model && model.downloadSize > 0 ? (model.downloadedBytes / model.downloadSize) * 100 : 0,
        error: null,
      },
    }));
    await runModelAction(modelId, () => api.installModel(modelId));
  }

  return (
    <div className="flex h-full">
      <dialog
        ref={removeDialog}
        aria-labelledby="remove-title"
        className="glass m-auto w-96 rounded-xl p-5 text-ink"
      >
        <h2 id="remove-title" className="font-semibold">
          Remove model files?
        </h2>
        <p className="mt-2 text-sm text-muted">
          <bdi>{snapshot.models.find((model) => model.id === removing)?.displayName}</bdi> will be
          removed from this device.
        </p>
        <form method="dialog" className="mt-5 flex justify-end gap-3">
          <button className="px-3 py-2 text-sm">Keep model</button>
          <button
            className="rounded-lg bg-bad-soft px-3 py-2 text-sm text-bad"
            onClick={() => {
              if (removing) void runModelAction(removing, () => api.uninstallModel(removing));
            }}
          >
            Remove files
          </button>
        </form>
      </dialog>
      <dialog
        ref={leaveDialog}
        aria-labelledby="discard-title"
        className="glass m-auto w-96 rounded-xl p-5 text-ink"
      >
        <h2 id="discard-title" className="font-semibold">
          Discard unsaved changes?
        </h2>
        <form method="dialog" className="mt-5 flex justify-end gap-3">
          <button className="px-3 py-2 text-sm" onClick={() => setPendingPage(null)}>
            Keep editing
          </button>
          <button
            className="rounded-lg bg-bad-soft px-3 py-2 text-sm text-bad"
            onClick={() => {
              if (pendingPage) setPage(pendingPage);
              setPendingPage(null);
            }}
          >
            Discard changes
          </button>
        </form>
      </dialog>
      <aside className="rail flex shrink-0 flex-col overflow-y-auto border-r border-line px-3 py-5">
        <div className="flex items-center gap-2.5 px-3 pt-1.5">
          <img src="/talknib.png" alt="" className="size-10 -mx-1.5" />
          <span className="text-[17px] font-semibold tracking-tight">TalkNib</span>
        </div>
        <nav className="mt-6 space-y-0.5" aria-label="Main navigation">
          {NAV.map((item) => {
            const Icon = item.icon;
            const active = page === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => navigate(item.id)}
                aria-current={active ? "page" : undefined}
                className={cx(
                  "focus-ring relative flex w-full items-center gap-3 rounded-lg px-3 py-2 text-sm font-medium transition-colors",
                  active
                    ? "bg-accent-soft text-accent"
                    : "text-muted hover:bg-surface-2 hover:text-ink",
                )}
              >
                <Icon className="size-4" />
                {item.label}
              </button>
            );
          })}
        </nav>

        <div className="min-h-6 flex-1" />

        <div className="border-t border-line px-3 pt-4">
          <div className="flex items-center gap-2 text-xs font-semibold">
            <span className={cx("size-2 rounded-full", engineTone)} />
            {engineLabel}
          </div>
          <div className="mt-1 truncate text-xs text-muted" dir="auto" title={activeModel?.id}>
            {activeModel ? activeModel.displayName : "No model selected"}
          </div>
        </div>
      </aside>

      <main
        ref={main}
        tabIndex={-1}
        aria-label={NAV.find((item) => item.id === page)?.label}
        className="min-w-0 flex-1 overflow-y-auto"
      >
        <div className="mx-auto w-full max-w-4xl px-8 py-7">
          {shortcutResult && (
            <div role="status" className="mb-3 flex items-center justify-between text-sm text-good">
              {shortcutResult}
              <button aria-label="Dismiss shortcut result" onClick={() => setShortcutResult("")}>
                <X className="size-4" />
              </button>
            </div>
          )}
          {localError && (
            <div
              role="alert"
              className="sticky top-0 z-30 mb-5 flex items-start gap-3 rounded-lg border border-bad/30 bg-bad-soft px-4 py-3 text-sm text-bad"
            >
              <TriangleAlert className="mt-0.5 size-4 shrink-0" />
              <div className="min-w-0 flex-1 leading-relaxed break-words">{localError}</div>
              <button
                type="button"
                aria-label="Dismiss error"
                className="focus-ring rounded-md p-0.5 opacity-70 hover:opacity-100"
                onClick={() => setLocalError(null)}
              >
                <X className="size-4" />
              </button>
            </div>
          )}

          {page === "dashboard" && (
            <Dashboard
              onConfigureTranslation={configureTranslation}
              onSelectMode={selectMode}
              pendingMode={pendingMode}
              recentPair={recentPair.current}
              snapshot={snapshot}
              devices={devices}
              onNavigate={navigate}
              onNotice={notify}
            />
          )}
          {page === "models" && (
            <Models
              openTranslation={openTranslation}
              snapshot={snapshot}
              progress={progress}
              busyModel={busyModel}
              onManageTranslation={(code, direction, remove) =>
                runModelAction("translation:" + code, () => api.manageTranslationPack(code, direction, remove))
              }
              onApplyPair={(changes) =>
                runModelAction("translation:pair", async () => {
                  const updated = await api.updateSettings({ ...snapshot.settings, ...changes });
                  setSnapshot(updated);
                  if (openTranslation && changes.translationTarget) navigate("dashboard");
                })
              }
              onConfigureTranslation={() => navigate("settings", "Voice")}
              onInstall={(id) => void install(id)}
              onPause={(id) => void runModelAction(id, () => api.pauseInstall(id))}
              onCancel={(id) => void runModelAction(id, () => api.cancelInstall(id))}
              onUninstall={(id) => {
                setRemoving(id);
                removeDialog.current?.showModal();
              }}
              onActivate={(id) => void runModelAction(id, () => api.setActiveModel(id))}
            />
          )}
          {page === "history" && (
            <History
              entries={history}
              enabled={remember}
              onEnable={(enabled) => {
                setRemember(enabled);
                setHistory([]);
              }}
              clear={() => setHistory([])}
            />
          )}
          {page === "dictionary" && <Dictionary settings={snapshot.settings} />}
          {page === "shortcuts" && <Shortcuts snapshot={snapshot} />}
          {page === "about" && <About snapshot={snapshot} />}
          {page === "settings" && (
            <Settings
              translationProgress={progress["translation:pair"]}
              initialCategory={settingsSection}
              snapshot={snapshot}
              devices={devices}
              devicesError={devicesError}
              refreshDevices={refreshDevices}
              onNotice={notify}
            />
          )}
        </div>
      </main>
    </div>
  );
}
