import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Copy, ExternalLink, Pencil, Trash2 } from "lucide-react";
import { Button, Card, Field, inputClass, formatAudioDuration } from "../ui";
import { errorMessage, updateSettings } from "../api";
import type { AppSnapshot, LastTranscription, SettingsSnapshot } from "../types";

export function Dictionary({ settings }: { settings: SettingsSnapshot }) {
  const [word, setWord] = useState("");
  const [replacement, setReplacement] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  const [message, setMessage] = useState("");
  const [saving, setSaving] = useState(false);
  const entries = Object.entries(settings.dictionary);
  function reset() {
    setEditing(null);
    setWord("");
    setReplacement("");
  }
  async function save(remove?: string) {
    const key = word.trim();
    const next = new Map(entries);
    if (remove) next.delete(remove);
    else {
      if (!key || /\s/.test(key) || !replacement.trim()) {
        setMessage("Enter one spoken word and its replacement.");
        return;
      }
      if (key !== editing && next.has(key)) {
        setMessage("This word already exists. Edit its replacement instead.");
        return;
      }
      if (editing) next.delete(editing);
      next.set(key, replacement.trim());
    }
    setSaving(true);
    try {
      await updateSettings({ ...settings, dictionary: Object.fromEntries(next) });
      if (!remove || editing === remove) reset();
      setMessage(remove ? "Entry removed." : "Entry saved.");
    } catch (e) {
      setMessage(errorMessage(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div data-unsaved={!!(word || replacement || editing) || undefined} className="space-y-5">
      <header>
        <h1>Dictionary</h1>
        <p className="mt-1 text-sm text-muted">
          Replace exact words after you stop in final typing mode. Capitalization matters.
        </p>
      </header>
      <form
        className="flex flex-wrap items-end gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          if (!saving) void save();
        }}
      >
        <div className="min-w-40 flex-1">
          <Field label="Spoken word" htmlFor="word">
            <input
              required
              id="word"
              dir="auto"
              className={inputClass}
              value={word}
              disabled={saving}
              onChange={(e) => setWord(e.target.value)}
            />
          </Field>
        </div>
        <div className="min-w-40 flex-1">
          <Field label="Type instead" htmlFor="replacement">
            <input
              required
              id="replacement"
              dir="auto"
              className={inputClass}
              value={replacement}
              disabled={saving}
              onChange={(e) => setReplacement(e.target.value)}
            />
          </Field>
        </div>
        <Button type="submit" variant="primary" disabled={saving}>
          {editing ? "Save edit" : "Add word"}
        </Button>
        {editing && (
          <Button type="button" disabled={saving} onClick={reset}>
            Cancel
          </Button>
        )}
      </form>
      <p role="status" className="text-sm text-muted">
        {message}
      </p>
      <Card className="rows">
        {!entries.length && <p className="text-sm text-muted">No custom words yet.</p>}
        {entries.map(([key, value]) => (
          <div
            key={key}
            className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] items-center gap-4 text-sm"
          >
            <bdi>{key}</bdi>
            <bdi>{value}</bdi>
            <div className="controls">
              <Button
                size="sm"
                variant="ghost"
                title="Edit"
                aria-label={"Edit " + key}
                disabled={saving || !!(word || replacement || editing)}
                onClick={() => {
                  setWord(key);
                  setReplacement(value);
                  setEditing(key);
                  document.getElementById("word")?.focus();
                }}
              >
                <Pencil className="size-4" />
              </Button>
              <Button
                size="sm"
                variant="danger"
                title="Remove"
                aria-label={"Remove " + key}
                disabled={saving || !!(word || replacement || editing)}
                onClick={() => void save(key)}
              >
                <Trash2 className="size-4" />
              </Button>
            </div>
          </div>
        ))}
      </Card>
    </div>
  );
}

export function History({
  entries,
  clear,
  enabled,
  onEnable,
}: {
  entries: LastTranscription[];
  clear: () => void;
  enabled: boolean;
  onEnable: (value: boolean) => void;
}) {
  const [status, setStatus] = useState("");
  return (
    <div className="space-y-5">
      <header className="flex items-center justify-between">
        <div>
          <h1>History</h1>
          <p className="mt-1 text-sm text-muted">
            Up to 20 results from this session. The dashboard keeps the last result.
          </p>
        </div>
        <Button
          disabled={!entries.length}
          onClick={() => {
            clear();
            setStatus("");
          }}
        >
          Clear history
        </Button>
      </header>
      <label className="flex items-center gap-2 text-sm">
        <input
          type="checkbox"
          className="size-4 accent-[var(--accent)]"
          checked={enabled}
          onChange={(event) => {
            onEnable(event.target.checked);
            setStatus("");
          }}
        />
        Keep new results in memory until you quit. Turning this off clears history.
      </label>
      <div role="status" className="text-sm text-muted">
        {status}
      </div>
      <div className="divide-y divide-line border-y border-line">
        {!entries.length && <p className="py-5 text-sm text-muted">No saved results this session.</p>}
        {entries.map((entry) => (
          <article key={entry.atMs} className="flex items-start gap-4 py-4">
            <div className="min-w-0 flex-1">
              <div className="mb-1.5 flex flex-wrap gap-3 text-xs text-muted">
                <time>{new Date(entry.atMs).toLocaleTimeString()}</time>
                <bdi>{entry.modelId}</bdi>
                <span>{formatAudioDuration(entry.audioMs)}</span>
                {!entry.injected && <span className="text-warn">Not inserted</span>}
              </div>
              <p dir="auto" className="whitespace-pre-wrap text-[15px] leading-relaxed">
                {entry.text}
              </p>
            </div>
            <Button
              size="sm"
              variant="ghost"
              title="Copy transcription"
              aria-label="Copy transcription"
              onClick={() =>
                void Promise.resolve()
                  .then(() => navigator.clipboard.writeText(entry.text))
                  .then(
                    () => setStatus("Copied."),
                    () => setStatus("Could not copy. Select the text to copy manually."),
                  )
              }
            >
              <Copy className="size-4" />
            </Button>
          </article>
        ))}
      </div>
    </div>
  );
}

export function About({ snapshot }: { snapshot: AppSnapshot }) {
  const [linkFailed, setLinkFailed] = useState(false);
  return (
    <div className="space-y-5">
      <h1 className="flex items-center gap-3">
        <img src="/voxtype.png" alt="" className="size-14" /> About VoxType
      </h1>
      <p>Speak anywhere. Type everywhere.</p>
      <Card className="rows text-sm">
        <p>Version {snapshot.version}</p>
        <p>Speech recognition runs locally. Audio stays on this device.</p>
        <p>GNU General Public License v3.0 or later</p>
        <div className="flex flex-wrap items-center gap-2">
          <a
            href="https://github.com/alifirozjaei/voxtype"
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1.5 text-accent hover:underline"
            onClick={(event) => {
              event.preventDefault();
              setLinkFailed(false);
              void invoke("open_repository").catch(() => setLinkFailed(true));
            }}
          >
            alifirozjaei/voxtype
            <ExternalLink aria-hidden="true" className="size-3.5" />
          </a>
          <span className="text-xs text-muted">Coming soon on GitHub</span>
          {linkFailed && (
            <p role="alert" className="w-full text-bad">
              Could not open your browser. Copy the link to open it manually.
            </p>
          )}
        </div>
        <p className="text-muted">
          Data directory
          <br />
          <bdi className="font-mono text-xs text-ink">{snapshot.dataDir}</bdi>
        </p>
      </Card>
    </div>
  );
}
