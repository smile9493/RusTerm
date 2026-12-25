import type { AppSettings, ThemeMode, ThemeName } from "./shared";

export type TermPalette = Record<string, string>;

const ARGUS_LIGHT: TermPalette = {
  background: "#f3f3f3",
  foreground: "#1b1c22",
  cursor: "#0067c0",
  cursorAccent: "#f3f3f3",
  selectionBackground: "#c5ddf2",
  black: "#1b1c22",
  red: "#c42b1c",
  green: "#1f9d55",
  yellow: "#c27a00",
  blue: "#0067c0",
  magenta: "#6a52ec",
  cyan: "#0a8bbd",
  white: "#5b5f6d",
  brightBlack: "#8e92a0",
  brightRed: "#d4655a",
  brightGreen: "#3d9140",
  brightYellow: "#a36b00",
  brightBlue: "#1975c5",
  brightMagenta: "#7b68ee",
  brightCyan: "#0a8bbd",
  brightWhite: "#1b1c22",
};

const ARGUS_DARK: TermPalette = {
  background: "#202020",
  foreground: "#f1f2f6",
  cursor: "#4cc2ff",
  cursorAccent: "#202020",
  selectionBackground: "#1d4a66",
  black: "#2b2b2b",
  red: "#ff6a5c",
  green: "#4fd18b",
  yellow: "#f4b446",
  blue: "#4cc2ff",
  magenta: "#9b8cff",
  cyan: "#46cff4",
  white: "#a9adbb",
  brightBlack: "#6f7384",
  brightRed: "#ff8b80",
  brightGreen: "#93dd8f",
  brightYellow: "#f4b446",
  brightBlue: "#6ccdff",
  brightMagenta: "#b3a6ff",
  brightCyan: "#46cff4",
  brightWhite: "#f1f2f6",
};

const ONEDARK_DARK: TermPalette = {
  background: "#282c34",
  foreground: "#abb2bf",
  cursor: "#528bff",
  cursorAccent: "#282c34",
  selectionBackground: "#3e4451",
  black: "#282c34",
  red: "#e06c75",
  green: "#98c379",
  yellow: "#e5c07b",
  blue: "#61afef",
  magenta: "#c678dd",
  cyan: "#56b6c2",
  white: "#abb2bf",
  brightBlack: "#5c6370",
  brightRed: "#e06c75",
  brightGreen: "#98c379",
  brightYellow: "#e5c07b",
  brightBlue: "#61afef",
  brightMagenta: "#c678dd",
  brightCyan: "#56b6c2",
  brightWhite: "#ffffff",
};

const SOLARIZED_DARK: TermPalette = {
  background: "#002b36",
  foreground: "#839496",
  cursor: "#268bd2",
  cursorAccent: "#002b36",
  selectionBackground: "#073642",
  black: "#073642",
  red: "#dc322f",
  green: "#859900",
  yellow: "#b58900",
  blue: "#268bd2",
  magenta: "#d33682",
  cyan: "#2aa198",
  white: "#eee8d5",
  brightBlack: "#586e75",
  brightRed: "#cb4b16",
  brightGreen: "#586e75",
  brightYellow: "#657b83",
  brightBlue: "#839496",
  brightMagenta: "#6c71c4",
  brightCyan: "#93a1a1",
  brightWhite: "#fdf6e3",
};

export function resolveThemeMode(mode: ThemeMode): "light" | "dark" {
  if (mode === "light" || mode === "dark") return mode;
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function termPalette(mode: "light" | "dark", name: ThemeName): TermPalette {
  if (mode === "light") return ARGUS_LIGHT;
  if (name === "onedark") return ONEDARK_DARK;
  if (name === "solarized") return SOLARIZED_DARK;
  return ARGUS_DARK;
}

export function applyUiTheme(settings: AppSettings): void {
  document.documentElement.dataset.themeMode = resolveThemeMode(settings.themeMode);
  document.documentElement.dataset.themeName = settings.themeName;
}
