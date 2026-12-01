// Decodes the packed u32 colors from src/protocol/wire.rs `color_to_u32`:
//   0x00_0000XX  named ratatui color (0 = Reset/default, 1..=16 = ANSI order below)
//   0x01_0000II  256-color palette index
//   0x02_RRGGBB  truecolor

export interface Theme {
  foreground: string;
  background: string;
  cursor: string;
  selection: string;
  /** ANSI 0..15. */
  ansi: string[];
}

export const DEFAULT_THEME: Theme = {
  foreground: "#d7dae0",
  background: "#16181d",
  cursor: "#f0c674",
  selection: "rgba(120, 160, 255, 0.35)",
  ansi: [
    "#1d1f21", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#c5c8c6",
    "#5c6370", "#ff7a85", "#b5e890", "#ffd88a", "#82c4ff", "#de9bf0", "#7fd8e3", "#ffffff",
  ],
};

// ratatui named colors 1..=16 in wire order: Black, Red, Green, Yellow, Blue, Magenta,
// Cyan, Gray, DarkGray, LightRed, LightGreen, LightYellow, LightBlue, LightMagenta,
// LightCyan, White. Gray is ANSI 7 and DarkGray is ANSI 8.
const NAMED_TO_ANSI = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

const CUBE_STEPS = [0, 95, 135, 175, 215, 255];

function hex(r: number, g: number, b: number): string {
  return `#${((1 << 24) | (r << 16) | (g << 8) | b).toString(16).slice(1)}`;
}

/** xterm 256-color palette entry for indices 16..255. */
export function paletteColor(index: number, theme: Theme): string {
  if (index < 16) return theme.ansi[index] ?? theme.foreground;
  if (index < 232) {
    const i = index - 16;
    return hex(CUBE_STEPS[Math.floor(i / 36)]!, CUBE_STEPS[Math.floor(i / 6) % 6]!, CUBE_STEPS[i % 6]!);
  }
  const level = 8 + (index - 232) * 10;
  return hex(level, level, level);
}

/** Returns a CSS color, or `null` for the default (Reset) color. */
export function decodeColor(packed: number, theme: Theme): string | null {
  const kind = packed >>> 24;
  if (kind === 0x02) {
    return hex((packed >>> 16) & 0xff, (packed >>> 8) & 0xff, packed & 0xff);
  }
  if (kind === 0x01) {
    return paletteColor(packed & 0xff, theme);
  }
  const named = packed & 0xff;
  if (named === 0 || named > 16) return null;
  return theme.ansi[NAMED_TO_ANSI[named - 1]!] ?? null;
}

// ratatui `Modifier` bits, plus Herdr's underline style in bits 12..15.
export const BOLD = 0x0001;
export const DIM = 0x0002;
export const ITALIC = 0x0004;
export const UNDERLINED = 0x0008;
export const REVERSED = 0x0040;
export const HIDDEN = 0x0080;
export const CROSSED_OUT = 0x0100;
export const UNDERLINE_STYLE_SHIFT = 12;

export function underlineStyle(modifier: number): number {
  return (modifier >>> UNDERLINE_STYLE_SHIFT) & 0x0f;
}
