import { describe, expect, it } from "vitest";

import { MOD_ALT, MOD_CONTROL, MOD_SHIFT } from "../../shared/protocol";
import { guiShortcut, keyEventToInput, type KeyLike } from "./keys";

const key = (k: string, mods: Partial<KeyLike> = {}): KeyLike => ({
  key: k,
  shiftKey: false,
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  repeat: false,
  ...mods,
});

describe("keyEventToInput", () => {
  it("types plain characters as text", () => {
    expect(keyEventToInput(key("a"))).toEqual({
      Key: { code: { Char: "a" }, modifiers: 0, kind: "Press", repeat_count: 1, generated_text: "a", tracks_release: false },
    });
    expect(keyEventToInput(key("A", { shiftKey: true }))).toMatchObject({
      Key: { code: { Char: "A" }, modifiers: MOD_SHIFT, generated_text: "A" },
    });
    expect(keyEventToInput(key("é"))).toMatchObject({ Key: { code: { Char: "é" }, generated_text: "é" } });
  });

  it("sends chords without text so the server encodes them", () => {
    expect(keyEventToInput(key("c", { ctrlKey: true }))).toMatchObject({
      Key: { code: { Char: "c" }, modifiers: MOD_CONTROL, generated_text: null },
    });
    expect(keyEventToInput(key("x", { altKey: true }))).toMatchObject({
      Key: { modifiers: MOD_ALT, generated_text: null },
    });
  });

  it("maps named and function keys", () => {
    expect(keyEventToInput(key("Enter"))).toMatchObject({ Key: { code: "Enter", generated_text: null } });
    expect(keyEventToInput(key("ArrowUp"))).toMatchObject({ Key: { code: "Up" } });
    expect(keyEventToInput(key("Escape"))).toMatchObject({ Key: { code: "Esc" } });
    expect(keyEventToInput(key("Tab", { shiftKey: true }))).toMatchObject({ Key: { code: "BackTab", modifiers: MOD_SHIFT } });
    expect(keyEventToInput(key("F12"))).toMatchObject({ Key: { code: { F: 12 } } });
    expect(keyEventToInput(key("ArrowLeft", { repeat: true }))).toMatchObject({ Key: { kind: "Repeat" } });
  });

  it("ignores modifiers, dead keys and composition", () => {
    expect(keyEventToInput(key("Shift", { shiftKey: true }))).toBeNull();
    expect(keyEventToInput(key("Control", { ctrlKey: true }))).toBeNull();
    expect(keyEventToInput(key("Dead"))).toBeNull();
    expect(keyEventToInput(key("a", { isComposing: true }))).toBeNull();
  });
});

describe("guiShortcut", () => {
  it("keeps copy and paste chords for the GUI", () => {
    expect(guiShortcut(key("V", { ctrlKey: true, shiftKey: true }))).toBe("paste");
    expect(guiShortcut(key("C", { ctrlKey: true, shiftKey: true }))).toBe("copy");
    expect(guiShortcut(key("Insert", { shiftKey: true }))).toBe("paste");
    expect(guiShortcut(key("c", { ctrlKey: true }))).toBeNull();
    expect(guiShortcut(key("v", { ctrlKey: true }))).toBeNull();
  });
});
