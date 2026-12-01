import { describe, expect, it } from "vitest";

import { DEFAULT_THEME, decodeColor, paletteColor, underlineStyle } from "./colors";

describe("decodeColor", () => {
  it("treats Reset as the default color", () => {
    expect(decodeColor(0, DEFAULT_THEME)).toBeNull();
  });

  it("maps ratatui named colors to ANSI slots", () => {
    expect(decodeColor(0x01, DEFAULT_THEME)).toBe(DEFAULT_THEME.ansi[0]); // Black
    expect(decodeColor(0x02, DEFAULT_THEME)).toBe(DEFAULT_THEME.ansi[1]); // Red
    expect(decodeColor(0x08, DEFAULT_THEME)).toBe(DEFAULT_THEME.ansi[7]); // Gray
    expect(decodeColor(0x09, DEFAULT_THEME)).toBe(DEFAULT_THEME.ansi[8]); // DarkGray
    expect(decodeColor(0x10, DEFAULT_THEME)).toBe(DEFAULT_THEME.ansi[15]); // White
  });

  it("decodes palette and truecolor", () => {
    expect(decodeColor(0x0100_0003, DEFAULT_THEME)).toBe(DEFAULT_THEME.ansi[3]);
    expect(decodeColor(0x0100_0010, DEFAULT_THEME)).toBe("#000000");
    expect(decodeColor(0x0100_00e7, DEFAULT_THEME)).toBe("#ffffff");
    expect(decodeColor(0x0100_00e8, DEFAULT_THEME)).toBe("#080808");
    expect(decodeColor(0x0212_34ab, DEFAULT_THEME)).toBe("#1234ab");
    expect(paletteColor(196, DEFAULT_THEME)).toBe("#ff0000");
  });

  it("reads the underline style nibble", () => {
    expect(underlineStyle(0x3008)).toBe(3);
    expect(underlineStyle(0x0008)).toBe(0);
  });
});
