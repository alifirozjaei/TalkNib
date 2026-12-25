//! Native shortcuts. Keep one handler per physical chord, even when actions swap.
use crate::app::{AppState, HotkeySnapshot, on_hotkey, start_with_hold};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use voxtype_session::SessionState;
use voxtype_settings::Settings;

const GLOBAL: &[&str] = &[
    "toggle", "hold", "pause", "stop", "cancel", "window", "widget",
];
const LOCAL: &[&str] = &[
    "copy",
    "mode",
    "dashboard",
    "models",
    "dictionary",
    "history",
    "settings",
    "shortcuts",
    "about",
];
type Map = HashMap<Shortcut, String>;

#[derive(Default)]
pub struct Bindings {
    pub save_lock: Mutex<()>,
    active: Mutex<Map>,
    pressed: Mutex<HashSet<Shortcut>>,
    capture: AtomicBool,
    changing: AtomicBool,
    held: Mutex<Option<(Shortcut, Arc<Hold>)>>,
}

// A key-up can arrive before lazy loading or target capture has finished.
#[derive(Default)]
pub struct Hold {
    released: AtomicBool,
    session: Mutex<Option<u64>>,
}

impl Hold {
    pub fn released(&self) -> bool {
        self.released.load(Ordering::SeqCst)
    }
    pub fn attach(&self, state: &AppState, id: u64) {
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        if self.released() {
            let _ = state.sessions.stop_if_current(id);
        } else {
            *session = Some(id);
        }
    }
    fn release(&self, state: &AppState) {
        self.released.store(true, Ordering::SeqCst);
        if let Some(id) = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = state.sessions.stop_if_current(id);
        }
    }
}

impl Bindings {
    pub fn stop_capture(&self) {
        self.capture.store(false, Ordering::SeqCst);
    }
}

#[tauri::command]
pub fn set_capture(
    window: tauri::WebviewWindow,
    bindings: tauri::State<'_, Bindings>,
    enabled: bool,
) -> Result<(), String> {
    if window.label() != "main" || (enabled && !window.is_focused().unwrap_or(false)) {
        return Err("Focus the main window to edit a shortcut.".into());
    }
    bindings.capture.store(enabled, Ordering::SeqCst);
    Ok(())
}

fn parse(settings: &Settings) -> Result<Map, String> {
    if settings.shortcuts.contains_key("toggle") {
        return Err("The toggle action already uses the hotkey field.".into());
    }
    let mut keys = HashMap::new();
    let mut globals = Map::new();
    for (action, raw) in std::iter::once(("toggle", settings.hotkey.as_str())).chain(
        settings
            .shortcuts
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str())),
    ) {
        if !GLOBAL.contains(&action) && !LOCAL.contains(&action) {
            return Err(format!("Unknown shortcut action: {action}"));
        }
        let chord = raw
            .parse::<Shortcut>()
            .map_err(|e| format!("Invalid shortcut for {action}: {e}"))?;
        if chord.mods.is_empty()
            && !matches!(
                chord.key,
                Code::F1
                    | Code::F2
                    | Code::F3
                    | Code::F4
                    | Code::F5
                    | Code::F6
                    | Code::F7
                    | Code::F8
                    | Code::F9
                    | Code::F10
                    | Code::F11
                    | Code::F12
            )
        {
            return Err(format!("Add a modifier to {raw}."));
        }
        let system = if cfg!(target_os = "macos") {
            Modifiers::SUPER
        } else {
            Modifiers::CONTROL
        };
        if (chord.mods == Modifiers::ALT && matches!(chord.key, Code::Tab | Code::F4))
            || (chord.mods == (Modifiers::CONTROL | Modifiers::ALT) && chord.key == Code::Delete)
            || (chord.mods == system
                && matches!(
                    chord.key,
                    Code::KeyC
                        | Code::KeyV
                        | Code::KeyX
                        | Code::KeyZ
                        | Code::KeyA
                        | Code::KeyQ
                        | Code::KeyW
                        | Code::KeyS
                ))
            || (chord.mods == Modifiers::SUPER
                && matches!(
                    chord.key,
                    Code::Space
                        | Code::Tab
                        | Code::KeyL
                        | Code::KeyD
                        | Code::KeyQ
                        | Code::KeyH
                        | Code::KeyM
                        | Code::KeyW
                ))
        {
            return Err(format!("{raw} is reserved for the system or editing."));
        }
        if let Some(previous) = keys.insert(chord, action) {
            return Err(format!(
                "{raw} conflicts with {previous}. Clear it before assigning {action}."
            ));
        }
        if GLOBAL.contains(&action) {
            globals.insert(chord, action.into());
        }
    }
    Ok(globals)
}

pub fn initialize(app: &AppHandle, settings: &Settings) {
    if let Err(error) = apply(app, settings, false) {
        let state = app.state::<AppState>();
        *state
            .hotkey_status
            .write()
            .unwrap_or_else(PoisonError::into_inner) = HotkeySnapshot {
            accelerator: settings.hotkey.clone(),
            registered: false,
            error: Some(error),
        };
    }
}

// Stage new chords before touching working ones. Never hold a callback-visible
// mutex across a call to the OS (registration runs on the main thread).
pub fn apply(app: &AppHandle, next: &Settings, persist: bool) -> Result<(), String> {
    let desired = parse(next)?;
    let bindings = app.state::<Bindings>();
    let state = app.state::<AppState>();
    // A held chord must retain its release handler until the session is stopped.
    bindings.changing.store(true, Ordering::SeqCst);
    struct Applying<'a>(&'a AtomicBool);
    impl Drop for Applying<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }
    let _applying = Applying(&bindings.changing);
    if bindings
        .held
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
    {
        return Err("Release push to talk before changing shortcuts.".into());
    }
    let old = bindings
        .active
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let plugin = app.global_shortcut();
    let register = |key: Shortcut| {
        plugin
            .on_shortcut(key, |app, key, event| dispatch(app, *key, event.state()))
            .map_err(|e| e.to_string())
    };
    let unregister = |key: Shortcut| plugin.unregister(key).map_err(|e| e.to_string());
    let commit = || {
        if persist {
            next.save(&state.paths.config_file())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    if let Err((message, restored)) = replace(&old, &desired, register, unregister, commit) {
        if *bindings
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            != restored
        {
            *bindings
                .active
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = restored;
            let mut status = state
                .hotkey_status
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            status.registered = false;
            status.error = Some(message.clone());
            drop(status);
            state.emit_snapshot(app);
        }
        return Err(message);
    }
    bindings
        .pressed
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|key| desired.contains_key(key));
    *bindings
        .active
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = desired;
    *state
        .hotkey_status
        .write()
        .unwrap_or_else(PoisonError::into_inner) = HotkeySnapshot {
        accelerator: next.hotkey.clone(),
        registered: true,
        error: None,
    };
    Ok(())
}

// A swap only changes dispatch metadata. For other edits, keep a journal of
// the OS calls that succeeded, including failures from the persistence step.
fn replace(
    old: &Map,
    desired: &Map,
    register: impl Fn(Shortcut) -> Result<(), String>,
    unregister: impl Fn(Shortcut) -> Result<(), String>,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), (String, Map)> {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let result = (|| {
        for (&key, action) in desired {
            if !old.contains_key(&key) {
                register(key).map_err(|e| {
                    format!("Cannot register {action} ({key}): {e}. Choose another shortcut.")
                })?;
                added.push(key);
            }
        }
        for &key in old.keys() {
            if !desired.contains_key(&key) {
                unregister(key).map_err(|e| format!("Cannot release {key}: {e}"))?;
                removed.push(key);
            }
        }
        save()
    })();
    if let Err(mut message) = result {
        let mut restored = old.clone();
        for key in added {
            if let Err(e) = unregister(key) {
                message.push_str(&format!(" Cannot release {key}: {e}"));
            }
        }
        for key in removed {
            if let Err(e) = register(key) {
                restored.remove(&key);
                message.push_str(&format!(" Cannot restore {key}: {e}"));
            }
        }
        return Err((message, restored));
    }
    Ok(())
}

fn dispatch(app: &AppHandle, key: Shortcut, event: ShortcutState) {
    let bindings = app.state::<Bindings>();
    let state = app.state::<AppState>();
    if event == ShortcutState::Released {
        bindings
            .pressed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        let mut held = bindings.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, hold)) = held.take_if(|(pressed, _)| *pressed == key) {
            hold.release(&state);
        }
        return;
    }
    if !bindings
        .pressed
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key)
    {
        return;
    }
    let action = bindings
        .active
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned();
    if action.is_none() {
        return;
    }
    if bindings.capture.load(Ordering::SeqCst) {
        let _ = app.emit_to("main", "voxtype://captured", key.to_string());
        return;
    }
    if bindings.changing.load(Ordering::SeqCst) {
        return;
    }
    match action.as_deref() {
        Some("toggle") => on_hotkey(app),
        Some("hold") if !state.sessions.state().is_active() => {
            let hold = Arc::new(Hold::default());
            {
                let mut held = bindings.held.lock().unwrap_or_else(PoisonError::into_inner);
                if bindings.changing.load(Ordering::SeqCst) || held.is_some() {
                    return;
                }
                *held = Some((key, hold.clone()));
            }
            let app = app.clone();
            std::thread::spawn(move || {
                let state = app.state::<AppState>();
                if !hold.released()
                    && let Err(e) = start_with_hold(&state, &app, Some(&hold))
                {
                    state.set_notice(&app, Some(e));
                }
            });
        }
        Some("pause") => {
            let result = match state.sessions.state() {
                SessionState::Paused { .. } => state.sessions.resume(),
                SessionState::Recording { .. } => state.sessions.pause(),
                _ => return,
            };
            if let Err(e) = result {
                state.set_notice(app, Some(e.to_string()));
            }
        }
        Some("stop") if state.sessions.state().is_active() => {
            if let Err(error) = state.sessions.stop() {
                state.set_notice(app, Some(error.to_string()));
            }
        }
        Some("cancel") if state.sessions.state().is_active() => {
            if let Err(error) = state.sessions.cancel() {
                state.set_notice(app, Some(error.to_string()));
            }
        }
        Some("window") => crate::show_main_window(app),
        Some("widget") if state.sessions.state().is_active() => {
            if !state
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .show_widget
            {
                state.set_notice(
                    app,
                    Some("Enable the recording widget in Settings first.".into()),
                );
                return;
            }
            if let Some(window) = app.get_webview_window("widget") {
                if window.is_visible().unwrap_or(false) {
                    let _ = window.hide();
                } else {
                    let _ = window.show();
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_and_reserved_keys() {
        let mut s = Settings::default();
        assert_eq!(parse(&s).unwrap().len(), 1);
        for key in [
            "Shift+CmdOrCtrl+Space",
            "Alt+F4",
            "KeyB",
            "Ctrl+Alt+Delete",
            "Alt+Tab",
            "Command+Space",
            "Invalid+KeyA",
        ] {
            s.shortcuts.insert("hold".into(), key.into());
            assert!(parse(&s).is_err(), "{key}");
        }
        s.shortcuts.insert("hold".into(), "Control+Alt+KeyB".into());
        s.shortcuts.insert("history".into(), "Control+Alt+B".into());
        assert!(parse(&s).is_err());
        s.shortcuts
            .insert("history".into(), "Control+Digit2".into());
        assert_eq!(parse(&s).unwrap().len(), 2);
    }

    #[test]
    fn swaps_defaults_and_local_only_bindings() {
        let mut settings = Settings::default();
        settings
            .shortcuts
            .insert("hold".into(), "Control+Shift+KeyD".into());
        settings
            .shortcuts
            .insert("window".into(), "Alt+Shift+KeyO".into());
        settings
            .shortcuts
            .insert("history".into(), "Control+Digit2".into());
        let keys = parse(&settings).unwrap();
        assert_eq!(keys.len(), 3);
        std::mem::swap(
            &mut settings.hotkey,
            settings.shortcuts.get_mut("hold").unwrap(),
        );
        let swapped = parse(&settings).unwrap();
        assert_eq!(
            keys.keys().collect::<HashSet<_>>(),
            swapped.keys().collect::<HashSet<_>>()
        );
        assert_ne!(keys, swapped);
        settings
            .shortcuts
            .insert("toggle".into(), "Alt+KeyD".into());
        assert!(parse(&settings).is_err());
        settings.shortcuts.clear();
        settings
            .shortcuts
            .insert("unknown".into(), "Alt+KeyD".into());
        assert!(parse(&settings).is_err());
    }

    #[test]
    fn registration_and_persistence_failures_leave_previous_actions_intact() {
        use std::cell::RefCell;
        let old = parse(&Settings::default()).unwrap();
        let mut next = Settings {
            hotkey: "Control+Alt+KeyD".into(),
            ..Default::default()
        };
        next.shortcuts
            .insert("hold".into(), "Control+Shift+KeyY".into());
        let desired = parse(&next).unwrap();
        for fail_at in [1, 2, 3, 4, 0] {
            let registered = RefCell::new(old.keys().copied().collect::<HashSet<_>>());
            let attempts = std::cell::Cell::new(0);
            let step = || {
                attempts.set(attempts.get() + 1);
                if attempts.get() == fail_at {
                    Err("injected failure".to_owned())
                } else {
                    Ok(())
                }
            };
            let result = replace(
                &old,
                &desired,
                |key| {
                    step()?;
                    assert!(registered.borrow_mut().insert(key));
                    Ok(())
                },
                |key| {
                    step()?;
                    assert!(registered.borrow_mut().remove(&key));
                    Ok(())
                },
                step,
            );
            let expected = if fail_at == 0 {
                result.unwrap();
                &desired
            } else {
                let (message, restored) = result.unwrap_err();
                assert!(message.contains("injected failure"));
                assert_eq!(restored, old);
                &old
            };
            assert_eq!(registered.into_inner(), expected.keys().copied().collect());
        }
    }
}
