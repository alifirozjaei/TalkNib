import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorMessage, updateSettings } from "../api";
import type { AppSnapshot } from "../types";
import { Button, KeyChips, Card } from "../ui";
import { groups, bindings, chord, conflict, defaults, globalActions } from "../shortcuts";

export function Shortcuts({ snapshot }: { snapshot: AppSnapshot }) {
  const [draft, setDraft] = useState<Record<string, string>>(() => bindings(snapshot.settings));
  const [editing, setEditing] = useState<string | null>(null);
  const [feedback, setFeedback] = useState("");
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const trigger = useRef<HTMLButtonElement | null>(null);
  const recording = useRef(false);
  const problem = conflict(draft);
  const current: Record<string, string> = bindings(snapshot.settings);
  const dirty =
    Object.keys(draft).length !== Object.keys(current).length ||
    Object.entries(draft).some(([id, value]) => value !== current[id]);

  useEffect(() => {
    if (!editing) return;
    let active = true;
    function finish(value?: string) {
      if (!active || !editing) return;
      active = false;
      if (value) {
        setDraft((previous) => ({ ...previous, [editing]: value }));
        setSaved(false);
        setFeedback("");
      }
      setEditing(null);
      trigger.current?.focus({ preventScroll: true });
    }
    function keydown(event: KeyboardEvent) {
      if (event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey) {
        finish();
        return;
      }
      event.preventDefault();
      event.stopImmediatePropagation();
      if (event.repeat || event.isComposing) return;
      if (event.key === "Escape") {
        finish();
        return;
      }
      const value = chord(event);
      if (value) finish(value);
    }
    const blur = () => finish();
    window.addEventListener("keydown", keydown, true);
    window.addEventListener("blur", blur);
    const subscription = listen<string>("voxtype://captured", ({ payload }) => finish(payload));
    return () => {
      active = false;
      window.removeEventListener("keydown", keydown, true);
      window.removeEventListener("blur", blur);
      void subscription.then((dispose) => dispose()).catch(() => {});
      void invoke("set_capture", { enabled: false }).catch(() => {});
    };
  }, [editing]);

  async function record(id: string, button: HTMLButtonElement) {
    if (recording.current) return;
    recording.current = true;
    setSaved(false);
    setFeedback("");
    setConfirm(false);
    try {
      await invoke("set_capture", { enabled: true });
      if (!button.isConnected || !document.hasFocus()) {
        await invoke("set_capture", { enabled: false });
        return;
      }
      trigger.current = button;
      setEditing(id);
    } catch (error) {
      setFeedback(errorMessage(error));
    } finally {
      recording.current = false;
    }
  }

  async function save() {
    if (busy || editing || problem) return;
    setBusy(true);
    setSaved(false);
    setFeedback("");
    const { toggle, ...shortcuts } = draft;
    try {
      const result = await updateSettings({
        ...snapshot.settings,
        hotkey: toggle,
        shortcuts,
        retryShortcuts: true,
      });
      setDraft(bindings(result.settings));
      setSaved(true);
      setFeedback("Shortcuts saved.");
    } catch (e) {
      setFeedback(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div data-unsaved={dirty || undefined} className="space-y-5">
      <div className="sticky top-0 z-10 space-y-3 bg-bg pb-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h1>Shortcuts</h1>
          <div className="controls">
            <Button
              variant="ghost"
              disabled={busy || !!editing}
              onClick={() => {
                setDraft(bindings(snapshot.settings));
                setFeedback("");
                setConfirm(false);
              }}
            >
              Revert
            </Button>
            <Button disabled={busy || !!editing} onClick={() => setConfirm(true)}>
              Reset all
            </Button>
            <Button
              variant="primary"
              disabled={
                busy || !!editing || !!problem || confirm || (!dirty && snapshot.hotkey.registered)
              }
              onClick={() => void save()}
            >
              {busy ? "Registering…" : "Save shortcuts"}
            </Button>
          </div>
        </div>
        {confirm && (
          <div className="glass controls rounded-lg p-3 text-sm">
            Restore all defaults in this draft?
            <Button
              size="sm"
              onClick={() => {
                setDraft(defaults);
                setSaved(true);
                setFeedback("Defaults restored. Save to apply.");
                setConfirm(false);
              }}
            >
              Restore defaults
            </Button>
            <Button size="sm" onClick={() => setConfirm(false)}>
              Keep draft
            </Button>
          </div>
        )}
        <p className="text-sm text-muted">
          Choose a binding and press the keys together. Escape cancels. Global actions work in other
          apps.
        </p>
        {snapshot.hotkey.error && (
          <p role="alert" className="text-sm text-bad">
            {snapshot.hotkey.error}
          </p>
        )}
        <p
          role="status"
          className={problem || (feedback && !saved) ? "text-sm text-bad" : "text-sm text-good"}
        >
          {editing ? "Listening for keys… Global actions suspended." : problem || feedback}
        </p>
      </div>
      {groups.map(([group, actions]) => (
        <section key={group}>
          <h2 className="mb-2">{group}</h2>
          <Card className="rows">
            {actions.map(([id, label]) => (
              <div key={id} className="flex flex-wrap items-center gap-2 text-sm">
                <div className="min-w-36 flex-1">
                  {label}
                  <div className="mt-1 text-xs text-muted">
                    {globalActions.has(id) ? "Global" : "Main window"}
                  </div>
                  <span className="sr-only" id={"shortcut-" + id} dir="ltr">
                    {editing === id ? "Press your shortcut now" : draft[id] || "Unassigned"}
                  </span>
                </div>
                <Button
                  disabled={busy || (!!editing && editing !== id)}
                  aria-label={"Record shortcut for " + label}
                  title={"Record shortcut for " + label}
                  aria-pressed={editing === id}
                  aria-describedby={"shortcut-" + id}
                  onClick={(e) => (editing ? setEditing(null) : void record(id, e.currentTarget))}
                >
                  {editing === id ? (
                    "Press keys… (Esc)"
                  ) : draft[id] ? (
                    <KeyChips accelerator={draft[id]} size="sm" />
                  ) : (
                    "Assign"
                  )}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={!!editing || busy || (!draft[id] && !defaults[id])}
                  aria-label={(defaults[id] ? "Reset " : "Clear ") + label}
                  onClick={() => {
                    const next = { ...draft };
                    if (defaults[id]) next[id] = defaults[id];
                    else delete next[id];
                    setDraft(next);
                    setFeedback("");
                  }}
                >
                  {defaults[id] ? "Reset" : "Clear"}
                </Button>
              </div>
            ))}
          </Card>
        </section>
      ))}
    </div>
  );
}
