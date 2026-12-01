import type { CursorState, WireCell } from "../../shared/protocol";
import {
  BOLD,
  CROSSED_OUT,
  decodeColor,
  DIM,
  HIDDEN,
  ITALIC,
  REVERSED,
  type Theme,
  underlineStyle,
  UNDERLINED,
} from "./colors";

export interface CellMetrics {
  width: number;
  height: number;
  /** Distance from the cell top to the text baseline. */
  baseline: number;
  fontSize: number;
  fontFamily: string;
}

export const FONT_FAMILY =
  '"JetBrains Mono", "Fira Code", "Cascadia Mono", "DejaVu Sans Mono", "Noto Sans Mono", Menlo, monospace';

/** Measures one monospace cell for `fontSize` CSS pixels. */
export function measureCell(fontSize: number, fontFamily = FONT_FAMILY): CellMetrics {
  const canvas = document.createElement("canvas");
  const ctx = canvas.getContext("2d");
  if (!ctx) return { width: Math.ceil(fontSize * 0.6), height: Math.ceil(fontSize * 1.3), baseline: fontSize, fontSize, fontFamily };
  ctx.font = `${fontSize}px ${fontFamily}`;
  const sample = ctx.measureText("MMMMMMMMMM");
  const width = Math.max(1, Math.round((sample.width / 10) * 100) / 100);
  const ascent = sample.fontBoundingBoxAscent || fontSize * 0.8;
  const descent = sample.fontBoundingBoxDescent || fontSize * 0.2;
  const height = Math.ceil((ascent + descent) * 1.12);
  const baseline = Math.round((height - (ascent + descent)) / 2 + ascent);
  return { width, height, baseline, fontSize, fontFamily };
}

export interface Frame {
  width: number;
  height: number;
  cells: WireCell[];
  cursor: CursorState | null;
}

interface Style {
  fg: string;
  bg: string | null;
  font: string;
  modifier: number;
}

function cellStyle(cell: Exclude<WireCell, null>, theme: Theme, metrics: CellMetrics): Style {
  const modifier = cell[3];
  let fg = decodeColor(cell[1], theme) ?? theme.foreground;
  let bg = decodeColor(cell[2], theme);
  if (modifier & REVERSED) {
    const swapped = bg ?? theme.background;
    bg = fg;
    fg = swapped;
  }
  const weight = modifier & BOLD ? "bold " : "";
  const style = modifier & ITALIC ? "italic " : "";
  return { fg, bg, font: `${style}${weight}${metrics.fontSize}px ${metrics.fontFamily}`, modifier };
}

/**
 * Paints `frame` at (`originX`, `originY`) CSS pixels. The context must already be
 * scaled for the device pixel ratio.
 */
export function paintFrame(
  ctx: CanvasRenderingContext2D,
  frame: Frame,
  metrics: CellMetrics,
  theme: Theme,
  originX = 0,
  originY = 0,
  showCursor = true,
): void {
  const { width: cw, height: ch } = metrics;
  ctx.fillStyle = theme.background;
  ctx.fillRect(originX, originY, frame.width * cw, frame.height * ch);
  ctx.textBaseline = "alphabetic";

  // Backgrounds first so wide glyphs are not overdrawn by the next cell's fill.
  for (let row = 0; row < frame.height; row += 1) {
    let runStart = -1;
    let runColor: string | null = null;
    const flush = (end: number) => {
      if (runColor && runStart >= 0) {
        ctx.fillStyle = runColor;
        ctx.fillRect(originX + runStart * cw, originY + row * ch, (end - runStart) * cw, ch);
      }
    };
    for (let column = 0; column < frame.width; column += 1) {
      const cell = frame.cells[row * frame.width + column];
      let color: string | null = runColor;
      if (cell) {
        color = cellStyle(cell, theme, metrics).bg;
      }
      if (color !== runColor) {
        flush(column);
        runColor = color;
        runStart = column;
      }
    }
    flush(frame.width);
  }

  let font = "";
  for (let row = 0; row < frame.height; row += 1) {
    const y = originY + row * ch;
    for (let column = 0; column < frame.width; column += 1) {
      const cell = frame.cells[row * frame.width + column];
      if (!cell) continue;
      const symbol = cell[0];
      const style = cellStyle(cell, theme, metrics);
      const x = originX + column * cw;
      if (symbol && symbol !== " " && !(style.modifier & HIDDEN)) {
        if (style.font !== font) {
          font = style.font;
          ctx.font = font;
        }
        ctx.globalAlpha = style.modifier & DIM ? 0.6 : 1;
        ctx.fillStyle = style.fg;
        ctx.fillText(symbol, x, y + metrics.baseline);
        ctx.globalAlpha = 1;
      }
      if (style.modifier & (UNDERLINED | CROSSED_OUT) || underlineStyle(style.modifier)) {
        ctx.fillStyle = style.fg;
        if (style.modifier & UNDERLINED || underlineStyle(style.modifier)) {
          ctx.fillRect(x, y + metrics.baseline + 2, cw, 1);
        }
        if (style.modifier & CROSSED_OUT) {
          ctx.fillRect(x, y + Math.round(ch / 2), cw, 1);
        }
      }
    }
  }

  const cursor = frame.cursor;
  if (showCursor && cursor?.visible && cursor.x < frame.width && cursor.y < frame.height) {
    const x = originX + cursor.x * cw;
    const y = originY + cursor.y * ch;
    ctx.fillStyle = theme.cursor;
    // DECSCUSR: 3/4 underline, 5/6 bar, anything else block.
    if (cursor.shape === 3 || cursor.shape === 4) {
      ctx.fillRect(x, y + ch - 2, cw, 2);
    } else if (cursor.shape === 5 || cursor.shape === 6) {
      ctx.fillRect(x, y, 2, ch);
    } else {
      ctx.globalAlpha = 0.7;
      ctx.fillRect(x, y, cw, ch);
      ctx.globalAlpha = 1;
      const cell = frame.cells[cursor.y * frame.width + cursor.x];
      if (cell && cell[0] && cell[0] !== " ") {
        ctx.font = cellStyle(cell, theme, metrics).font;
        font = ctx.font;
        ctx.fillStyle = theme.background;
        ctx.fillText(cell[0], x, y + metrics.baseline);
      }
    }
  }
}
