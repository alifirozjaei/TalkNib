// Types mirroring the Rust snapshot structs (serde JSON).
// Snapshot structs are camelCase; SessionState (serde tag = "state") keeps
// snake_case field names inside its variants.

export type SessionState =
  | { state: "idle" }
  | { state: "starting"; session_id: number }
  | {
      state: "recording";
      session_id: number;
      target_app: string | null;
      started_at_ms: number;
      mode: string;
    }
  | {
      state: "paused";
      session_id: number;
      target_app: string | null;
      started_at_ms: number;
      mode: string;
    }
  | { state: "processing"; session_id: number }
  | { state: "injecting"; session_id: number; target_app: string | null }
  | {
      state: "completed";
      session_id: number;
      text: string;
      injected: boolean;
      method: string | null;
      clipboard_restored: boolean | null;
      warnings: string[];
      target_app: string | null;
      audio_ms: number;
    }
  | { state: "cancelled"; session_id: number }
  | {
      state: "error";
      session_id: number | null;
      message: string;
      text: string | null;
    };

export interface EngineSnapshot {
  state: "no_model" | "loading" | "loaded" | "error";
  modelId: string | null;
  languages: string[];
  chunkMs: number;
  threadCount: number;
  error: string | null;
}

export interface ModelView {
  id: string;
  displayName: string;
  languages: string[];
  languageVariants: string[];
  version: string;
  downloadSize: number;
  installedSize: number;
  license: string;
  attribution: string;
  engineVersion: string;
  state:
    "not_installed" | "paused" | "installed" | "update_available" | "failed" | "not_installed" | string;
  downloadedBytes: number;
  stateDetail: string | null;
  isActive: boolean;
  requires: string[];
  optional: string[];
}

export interface SharedView {
  id: string;
  displayName: string;
  kind: string;
  required: boolean;
  installed: boolean;
  version: string;
  installedSize: number;
  license: string;
}

export type RecognitionMode = "final" | "live";

export interface SettingsSnapshot {
  activeModel: string | null;
  language: string | null;
  translationLanguages: string[];
  translationPackBytes: Record<string, number>;
  translationTarget: string | null;
  hotkey: string;
  shortcuts: Record<string, string>;
  dictionary: Record<string, string>;
  inputDevice: string | null;
  injectionMethod: "auto" | "native" | "clipboard";
  restoreClipboard: boolean;
  pasteSettleMs: number;
  recognitionMode: RecognitionMode;
  showWidget: boolean;
}

export interface LivePreview {
  session_id: number;
  committed: string;
  pending: string;
  language: string | null;
}

export interface HotkeySnapshot {
  accelerator: string;
  registered: boolean;
  error: string | null;
}

export interface InjectionCapabilities {
  nativeUnicodeTyping: boolean;
  clipboardPaste: boolean;
  replaceOwnedText: boolean;
  targetCapture: boolean;
}

export interface InjectorSnapshot {
  name: string;
  capabilities: InjectionCapabilities;
  permissions: "granted" | "denied" | "not_required" | "unknown" | string;
}

export interface LastTranscription {
  text: string;
  modelId: string | null;
  injected: boolean;
  method: string | null;
  clipboardRestored: boolean | null;
  warnings: string[];
  targetApp: string | null;
  atMs: number;
  audioMs: number;
}

export type TranslationDirection = "source" | "target" | "both";

export interface AppSnapshot {
  microphonePermission?: "not_determined" | "granted" | "denied" | "restricted" | "unknown";
  version: string;
  dataDir: string;
  engine: EngineSnapshot;
  models: ModelView[];
  installedTranslationPacks: Record<string, ("source" | "target")[]>;
  shared: SharedView[];
  settings: SettingsSnapshot;
  session: SessionState;
  preview: LivePreview | null;
  lastTranscription: LastTranscription | null;
  injector: InjectorSnapshot;
  hotkey: HotkeySnapshot;
  storageBytes: number;
  activeDownloads: string[];
  notice: string | null;
}

export interface DownloadProgress {
  id: string;
  phase: "downloading" | "verifying" | "installing" | "installed" | "paused" | "cancelled" | "failed";
  downloaded: number;
  total: number;
  percent: number;
  error: string | null;
}

export interface DeviceView {
  id: string;
  name: string;
  isDefault: boolean;
  sampleRate: number;
  channels: number;
}

export interface SettingsUpdate {
  retryShortcuts?: boolean;
  repairTranslation?: boolean;
  translationTarget: string | null;
  language: string | null;
  hotkey: string;
  shortcuts: Record<string, string>;
  dictionary: Record<string, string>;
  inputDevice: string | null;
  injectionMethod: "auto" | "native" | "clipboard";
  restoreClipboard: boolean;
  pasteSettleMs: number;
  recognitionMode: RecognitionMode;
  showWidget: boolean;
}

export type Page =
  "dashboard" | "models" | "settings" | "dictionary" | "history" | "shortcuts" | "about";
