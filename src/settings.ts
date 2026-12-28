import { api } from "./api";

export type ThemeName = "black" | "dracula" | "white";

export interface Settings {
  theme: ThemeName;
  fontFamily: string;
  fontSize: number;
  lineHeight: number;
  scrollback: number;
  cursorBlink: boolean;
  copyOnSelect: boolean;
  rightClickPaste: boolean;
  confirmMultilinePaste: boolean;
  gpuRenderer: boolean;
  sidebarWidth: number;
  sidebarVisible: boolean;
  restoreWorkspace: boolean;
  cat: boolean;
}

export const DEFAULT_FONT =
  "'Cascadia Mono', 'D2Coding', Consolas, 'Malgun Gothic', 'Noto Sans Mono CJK KR', 'DejaVu Sans Mono', monospace";

export const defaults: Settings = {
  theme: "black",
  fontFamily: DEFAULT_FONT,
  fontSize: 14,
  lineHeight: 1.1,
  scrollback: 10000,
  cursorBlink: true,
  copyOnSelect: true,
  rightClickPaste: true,
  confirmMultilinePaste: true,
  gpuRenderer: true,
  sidebarWidth: 240,
  sidebarVisible: true,
  restoreWorkspace: true,
  cat: true,
};

type Listener = (s: Settings) => void;
let current: Settings = { ...defaults };
const listeners = new Set<Listener>();
let saveTimer: number | undefined;
/** Lecture mode makes the letters big for the room only: the size that goes to disk stays the one from before, so a restart is normal. */
let heldFont: number | null = null;
export function holdSavedFont(size: number | null) {
  heldFont = size;
}

export async function loadSettings(): Promise<Settings> {
  try {
    const raw = await api.settingsGet("ui");
    if (raw) {
      const saved = JSON.parse(raw);
      // 0.1.0 had "dark" / "light": both map to the new default
      if (saved.theme !== "black" && saved.theme !== "dracula" && saved.theme !== "white") delete saved.theme;
      current = { ...defaults, ...saved };
    }
  } catch {
    /* first run */
  }
  return current;
}

export function getSettings(): Settings {
  return current;
}

export function updateSettings(patch: Partial<Settings>) {
  current = { ...current, ...patch };
  listeners.forEach((l) => l(current));
  window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => {
    api.settingsSet("ui", JSON.stringify(heldFont === null ? current : { ...current, fontSize: heldFont })).catch(() => {});
  }, 300);
}

export function onSettings(l: Listener): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

// black: pure black background, white text (Xshell-like). dracula: the standard Dracula palette.
// white: grey-white background (not #fff) with all 16 colours darkened to read on it (D17; tests/theme.test.mjs checks 4.5:1).
export const terminalThemes = {
  black: {
    background: "#000000",
    foreground: "#e8e8e8",
    cursor: "#22d3ee",
    cursorAccent: "#000000",
    selectionBackground: "#22d3ee55",
    black: "#000000",
    red: "#f87171",
    green: "#4ade80",
    yellow: "#facc15",
    blue: "#60a5fa",
    magenta: "#c084fc",
    cyan: "#22d3ee",
    white: "#e8e8e8",
    brightBlack: "#6b7280",
    brightRed: "#fca5a5",
    brightGreen: "#86efac",
    brightYellow: "#fde68a",
    brightBlue: "#93c5fd",
    brightMagenta: "#d8b4fe",
    brightCyan: "#67e8f9",
    brightWhite: "#ffffff",
  },
  dracula: {
    background: "#282a36",
    foreground: "#f8f8f2",
    cursor: "#f8f8f2",
    cursorAccent: "#282a36",
    selectionBackground: "#44475a",
    black: "#21222c",
    red: "#ff5555",
    green: "#50fa7b",
    yellow: "#f1fa8c",
    blue: "#bd93f9",
    magenta: "#ff79c6",
    cyan: "#8be9fd",
    white: "#f8f8f2",
    brightBlack: "#6272a4",
    brightRed: "#ff6e6e",
    brightGreen: "#69ff94",
    brightYellow: "#ffffa5",
    brightBlue: "#d6acff",
    brightMagenta: "#ff92df",
    brightCyan: "#a4ffff",
    brightWhite: "#ffffff",
  },
  white: {
    background: "#f7f6f9",
    foreground: "#17171a",
    cursor: "#0e7490",
    cursorAccent: "#f7f6f9",
    selectionBackground: "#0e749033",
    black: "#17171a",
    red: "#b91c1c",
    green: "#166534",
    yellow: "#854d0e",
    blue: "#1d4ed8",
    magenta: "#a21caf",
    cyan: "#155e75",
    white: "#5f5c67",
    brightBlack: "#5f5c67",
    brightRed: "#c81e1e",
    brightGreen: "#15803d",
    brightYellow: "#92400e",
    brightBlue: "#2563eb",
    brightMagenta: "#9d2fb0",
    brightCyan: "#0e7490",
    brightWhite: "#3a3840",
  },
};
