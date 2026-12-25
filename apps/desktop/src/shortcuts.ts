import type { SettingsSnapshot } from "./types";
import { isMac } from "./ui";

export const groups = [
  [
    "Recording",
    [
      ["toggle", "Start / stop dictation"],
      ["hold", "Push to talk"],
      ["pause", "Pause / resume"],
      ["cancel", "Cancel recording"],
    ],
  ],
  [
    "Transcription",
    [
      ["stop", "Finish transcription"],
      ["mode", "Switch final / live typing"],
    ],
  ],
  ["Text insertion", [["copy", "Copy last transcription"]]],
  [
    "Window and widget",
    [
      ["window", "Show main window"],
      ["widget", "Show / hide active widget"],
    ],
  ],
  [
    "General navigation",
    [
      ["dashboard", "Dashboard"],
      ["history", "History"],
      ["dictionary", "Dictionary"],
      ["models", "Models"],
      ["shortcuts", "Shortcuts"],
      ["settings", "Settings"],
      ["about", "About"],
    ],
  ],
] as const;

export const defaults: Record<string, string> = {
  toggle: "CommandOrControl+Shift+Space",
};
export const globalActions = new Set(["toggle", "hold", "pause", "cancel", "stop", "window", "widget"]);

export function bindings(settings: SettingsSnapshot) {
  return { ...settings.shortcuts, toggle: settings.hotkey };
}

export function chord(event: KeyboardEvent) {
  if (!event.code || /^(Meta|Alt|Control|Shift)(Left|Right)$/.test(event.code)) return "";
  return [
    event.metaKey && (isMac() ? "Command" : "Super"),
    event.ctrlKey && "Control",
    event.altKey && "Alt",
    event.shiftKey && "Shift",
    event.code,
  ]
    .filter(Boolean)
    .join("+");
}

function canonical(value: string) {
  return value
    .toLowerCase()
    .split("+")
    .map((part) => {
      const key = part.trim();
      if (/^(commandorcontrol|cmdorctrl|commandorctrl|cmdorcontrol)$/.test(key))
        return isMac() ? "super" : "control";
      if (/^(command|cmd|meta|super)$/.test(key)) return "super";
      if (key === "ctrl") return "control";
      if (key === "option") return "alt";
      return key.replace(/^key([a-z])$/, "$1").replace(/^digit(\d)$/, "$1");
    })
    .sort()
    .join("+");
}

export function localAction(keys: Record<string, string>, event: KeyboardEvent) {
  const pressed = canonical(chord(event));
  if (!pressed) return;
  return Object.keys(keys).find(
    (action) => !globalActions.has(action) && canonical(keys[action]) === pressed,
  );
}

export function conflict(keys: Record<string, string>) {
  const seen = new Map<string, string>();
  if (!keys.toggle) return "Set a toggle shortcut before saving.";
  for (const [, actions] of groups) {
    for (const [action, label] of actions) {
      const value = keys[action];
      if (!value) continue;
      const key = canonical(value);
      if (!key.includes("+") && !/^f([1-9]|1[0-2])$/.test(key))
        return label + " needs a modifier or a function key.";
      const other = seen.get(key);
      if (other) return label + " conflicts with " + other + ". Clear one binding first.";
      seen.set(key, label);
      const primary = isMac() ? "super" : "control";
      const reserved = [
        "Alt+Tab",
        "Alt+F4",
        "Control+Alt+Delete",
        "Super+Space",
        "Super+Tab",
        "Super+L",
        "Super+D",
        "Super+Q",
        "Super+H",
        "Super+M",
        "Super+W",
        ...["A", "C", "V", "X", "Z", "Q", "W", "S"].map((k) => primary + "+" + k),
      ];
      if (reserved.some((r) => canonical(r) === key))
        return label + " uses a system or editing shortcut.";
    }
  }
  return "";
}
