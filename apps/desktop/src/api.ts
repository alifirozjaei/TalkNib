import { invoke } from "@tauri-apps/api/core";
import type { AppSnapshot, DeviceView, SettingsUpdate, TranslationDirection } from "./types";

// Thin typed wrappers around the Rust commands. All heavy work happens on
// worker threads in Rust; these calls return quickly.

export const getSnapshot = () => invoke<AppSnapshot>("get_snapshot");

export const microphoneAccess = () => invoke<void>("microphone_access");

export const listDevices = () => invoke<DeviceView[]>("list_devices");

export const installModel = (modelId: string) =>
  invoke<void>("install_model", { modelId });

export const previewTranslation = (source: string, target: string) =>
  invoke<[number, number, number]>("preview_translation", { source, target });

export const manageTranslationPack = (code: string, direction: TranslationDirection, remove: boolean) =>
  invoke<void>("manage_translation_pack", { code, direction, remove });

export const pauseInstall = (modelId: string) =>
  invoke<void>("pause_install", { modelId });

export const cancelInstall = (modelId: string) =>
  invoke<void>("cancel_install", { modelId });

export const uninstallModel = (modelId: string) =>
  invoke<void>("uninstall_model", { modelId });

export const setActiveModel = (modelId: string) =>
  invoke<void>("set_active_model", { modelId });

export const startSession = () => invoke<void>("start_session");

export const startSessionFromUi = () => invoke<void>("start_session_from_ui");

export const stopSession = () => invoke<void>("stop_session");

export const cancelSession = () => invoke<void>("cancel_session");

export const pauseSession = () => invoke<void>("pause_session");

export const resumeSession = () => invoke<void>("resume_session");

export const updateSettings = (update: SettingsUpdate) =>
  invoke<AppSnapshot>("update_settings", { update });

export const requestPermissions = () =>
  invoke<AppSnapshot>("request_permissions");

export const clearNotice = () => invoke<void>("clear_notice");

export function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  try {
    return JSON.stringify(error);
  } catch {
    return String(error);
  }
}
