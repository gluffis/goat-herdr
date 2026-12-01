import type { KeyCode, PaneInputEvent } from "../../shared/protocol";
import { MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_SUPER } from "../../shared/protocol";

/** The subset of `KeyboardEvent` the mapping reads, so it can be tested without a DOM. */
export interface KeyLike {
  key: string;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  repeat: boolean;
  isComposing?: boolean;
}

const NAMED: Record<string, KeyCode> = {
  Backspace: "Backspace",
  Enter: "Enter",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  ArrowUp: "Up",
  ArrowDown: "Down",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  Tab: "Tab",
  Delete: "Delete",
  Insert: "Insert",
  Escape: "Esc",
};

export function modifierBits(event: KeyLike): number {
  return (
    (event.shiftKey ? MOD_SHIFT : 0) |
    (event.ctrlKey ? MOD_CONTROL : 0) |
    (event.altKey ? MOD_ALT : 0) |
    (event.metaKey ? MOD_SUPER : 0)
  );
}

function isSingleCharacter(key: string): boolean {
  return [...key].length === 1;
}

/**
 * Maps a DOM key event to Herdr's semantic pane key event. Returns null for keys that
 * produce nothing by themselves (modifiers, dead keys, IME composition).
 */
export function keyEventToInput(event: KeyLike): PaneInputEvent | null {
  if (event.isComposing || event.key === "Dead" || event.key === "Process" || event.key === "Unidentified") {
    return null;
  }
  const modifiers = modifierBits(event);
  let code: KeyCode | undefined = NAMED[event.key];
  let text: string | null = null;
  if (code === "Tab" && event.shiftKey) {
    code = "BackTab";
  }
  if (!code) {
    const fn = /^F(\d{1,2})$/.exec(event.key);
    if (fn) {
      code = { F: Number(fn[1]) };
    } else if (isSingleCharacter(event.key)) {
      code = { Char: event.key };
      // Only plain or shifted keys type text; chords are encoded by the server.
      if (!event.ctrlKey && !event.altKey && !event.metaKey) text = event.key;
    }
  }
  if (!code) return null;
  return {
    Key: {
      code,
      modifiers,
      kind: event.repeat ? "Repeat" : "Press",
      repeat_count: 1,
      generated_text: text,
      tracks_release: false,
    },
  };
}

/** Shortcuts the GUI keeps for itself instead of sending to the pane. */
export type GuiShortcut = "copy" | "paste";

export function guiShortcut(event: KeyLike): GuiShortcut | null {
  const primary = event.ctrlKey && event.shiftKey && !event.altKey;
  const mac = event.metaKey && !event.ctrlKey && !event.altKey;
  const key = event.key.toLowerCase();
  if ((primary || mac) && key === "c") return "copy";
  if ((primary || mac) && key === "v") return "paste";
  if (event.shiftKey && !event.ctrlKey && !event.altKey && event.key === "Insert") return "paste";
  return null;
}
