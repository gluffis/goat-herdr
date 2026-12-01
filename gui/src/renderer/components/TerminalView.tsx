import { useEffect, useRef } from "react";

import type { EndpointKey, MouseButton, MouseKind, PaneInputEvent } from "../../shared/protocol";
import { MOD_ALT, MOD_CONTROL, MOD_SHIFT } from "../../shared/protocol";
import { call, herdr, sendPaneInput, sendPopupInput } from "../api";
import { store } from "../store";
import { measureCell, paintFrame, type CellMetrics } from "../terminal/canvas";
import { DEFAULT_THEME } from "../terminal/colors";
import { guiShortcut, keyEventToInput } from "../terminal/keys";
import type { SurfaceModel } from "../terminal/surface";

const FONT_SIZE = 14;
const WHEEL_LINES = 3;

interface Props {
  endpoint: EndpointKey;
}

function popupOrigin(surface: SurfaceModel): { x: number; y: number } {
  const popup = surface.popup;
  if (!popup) return { x: 0, y: 0 };
  return {
    x: Math.max(0, Math.floor((surface.width - popup.frame.width) / 2)),
    y: Math.max(0, Math.floor((surface.height - popup.frame.height) / 2)),
  };
}

function mouseModifiers(event: MouseEvent | WheelEvent): number {
  return (event.shiftKey ? MOD_SHIFT : 0) | (event.ctrlKey ? MOD_CONTROL : 0) | (event.altKey ? MOD_ALT : 0);
}

function button(event: MouseEvent): MouseButton | null {
  return event.button === 0 ? "Left" : event.button === 1 ? "Middle" : event.button === 2 ? "Right" : null;
}

export function TerminalView({ endpoint }: Props) {
  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    const container = containerRef.current;
    const canvas = canvasRef.current;
    const input = inputRef.current;
    if (!container || !canvas || !input) return;
    const ctx = canvas.getContext("2d", { alpha: false });
    if (!ctx) return;

    let metrics: CellMetrics = measureCell(FONT_SIZE);
    let painted: { surface: SurfaceModel | null; version: number; w: number; h: number } = {
      surface: null,
      version: -1,
      w: 0,
      h: 0,
    };
    let frame = 0;
    let resizeTimer: number | undefined;
    let dragButton: MouseButton | null = null;
    let wheelRemainder = 0;

    const surface = () => store.endpoint(endpoint)?.surface ?? null;

    const paint = () => {
      frame = requestAnimationFrame(paint);
      const model = surface();
      const w = canvas.width;
      const h = canvas.height;
      if (painted.surface === model && painted.version === (model?.version ?? 0) && painted.w === w && painted.h === h) {
        return;
      }
      painted = { surface: model, version: model?.version ?? 0, w, h };
      const dpr = window.devicePixelRatio || 1;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.fillStyle = DEFAULT_THEME.background;
      ctx.fillRect(0, 0, w / dpr, h / dpr);
      if (!model) return;
      paintFrame(ctx, model, metrics, DEFAULT_THEME, 0, 0, !model.popup);
      if (model.popup) {
        const origin = popupOrigin(model);
        const px = origin.x * metrics.width;
        const py = origin.y * metrics.height;
        ctx.fillStyle = "rgba(0, 0, 0, 0.45)";
        ctx.fillRect(0, 0, model.width * metrics.width, model.height * metrics.height);
        paintFrame(ctx, model.popup.frame, metrics, DEFAULT_THEME, px, py, true);
        ctx.strokeStyle = DEFAULT_THEME.cursor;
        ctx.strokeRect(px - 0.5, py - 0.5, model.popup.frame.width * metrics.width + 1, model.popup.frame.height * metrics.height + 1);
      }
    };

    const fit = () => {
      const dpr = window.devicePixelRatio || 1;
      const { width, height } = container.getBoundingClientRect();
      canvas.style.width = `${width}px`;
      canvas.style.height = `${height}px`;
      canvas.width = Math.max(1, Math.floor(width * dpr));
      canvas.height = Math.max(1, Math.floor(height * dpr));
      const cols = Math.max(2, Math.floor(width / metrics.width));
      const rows = Math.max(2, Math.floor(height / metrics.height));
      window.clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(() => {
        herdr().setGeometry({
          cols,
          rows,
          cell_width_px: Math.round(metrics.width * dpr),
          cell_height_px: Math.round(metrics.height * dpr),
        });
      }, 60);
    };

    /** Sends events to the popup when one is open, else to the focused pane. */
    const sendToFocus = (events: PaneInputEvent[]) => {
      const model = surface();
      if (model?.popup) {
        sendPopupInput(endpoint, model.popup.terminal_id, events);
        return;
      }
      const paneId =
        model?.panes.find((pane) => pane.focused)?.pane_id ?? store.endpoint(endpoint)?.snapshot?.focused_pane_id;
      if (paneId) sendPaneInput(endpoint, paneId, events);
    };

    const onKeyDown = (event: KeyboardEvent) => {
      const shortcut = guiShortcut(event);
      if (shortcut === "paste") {
        event.preventDefault();
        void herdr().readClipboard().then((text) => text && sendToFocus([{ Paste: text }]));
        return;
      }
      if (shortcut === "copy") {
        // Selection is not implemented yet; let the pane see nothing rather than a stray ^C.
        event.preventDefault();
        return;
      }
      const mapped = keyEventToInput(event);
      if (!mapped) return;
      event.preventDefault();
      sendToFocus([mapped]);
    };

    const onCompositionEnd = (event: CompositionEvent) => {
      if (event.data) sendToFocus([{ TextCommit: event.data }]);
      input.value = "";
    };

    const onPaste = (event: ClipboardEvent) => {
      event.preventDefault();
      const text = event.clipboardData?.getData("text/plain");
      if (text) sendToFocus([{ Paste: text }]);
    };

    const cellAt = (event: MouseEvent) => {
      const rect = canvas.getBoundingClientRect();
      return {
        column: Math.floor((event.clientX - rect.left) / metrics.width),
        row: Math.floor((event.clientY - rect.top) / metrics.height),
      };
    };

    const sendMouse = (event: MouseEvent, kind: MouseKind, lines = 1): boolean => {
      const model = surface();
      if (!model) return false;
      const { column, row } = cellAt(event);
      if (model.popup) {
        const origin = popupOrigin(model);
        const c = column - origin.x;
        const r = row - origin.y;
        if (c < 0 || r < 0 || c >= model.popup.frame.width || r >= model.popup.frame.height) return false;
        if (!model.popup.mouse_reporting && typeof kind === "object") return false;
        sendPopupInput(endpoint, model.popup.terminal_id, [
          { Mouse: { kind, position: { Cell: { column: c, row: r } }, modifiers: mouseModifiers(event), lines } },
        ]);
        return true;
      }
      const pane = model.paneAt(column, row);
      if (!pane) return false;
      const isButton = typeof kind === "object";
      if (isButton && !pane.mouse_reporting) return false;
      const position = { Cell: { column: column - pane.inner_rect.x, row: row - pane.inner_rect.y } };
      sendPaneInput(endpoint, pane.pane_id, [
        { Mouse: { kind, position, modifiers: mouseModifiers(event), lines } },
      ]);
      return true;
    };

    const onMouseDown = (event: MouseEvent) => {
      input.focus({ preventScroll: true });
      const model = surface();
      const btn = button(event);
      if (!model || !btn) return;
      const { column, row } = cellAt(event);
      const pane = model.popup ? undefined : model.paneAt(column, row);
      if (pane && !pane.focused) {
        void call(endpoint, "pane.focus", { pane_id: pane.pane_id });
      }
      if (sendMouse(event, { Down: btn })) {
        dragButton = btn;
        event.preventDefault();
      }
    };

    const onMouseMove = (event: MouseEvent) => {
      if (dragButton) sendMouse(event, { Drag: dragButton });
    };

    const onMouseUp = (event: MouseEvent) => {
      const btn = button(event);
      if (dragButton && btn) sendMouse(event, { Up: btn });
      dragButton = null;
    };

    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const pixels = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? event.deltaY * metrics.height : event.deltaY;
      wheelRemainder += pixels;
      const steps = Math.trunc(wheelRemainder / metrics.height);
      if (steps === 0) return;
      wheelRemainder -= steps * metrics.height;
      const lines = Math.max(1, Math.round(Math.abs(steps) * (WHEEL_LINES / 3)));
      sendMouse(event, steps < 0 ? "ScrollUp" : "ScrollDown", lines);
    };

    const observer = new ResizeObserver(fit);
    observer.observe(container);
    const onDpr = () => {
      metrics = measureCell(FONT_SIZE);
      fit();
    };
    const dprQuery = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
    dprQuery.addEventListener("change", onDpr);
    void document.fonts?.ready.then(onDpr);

    input.addEventListener("keydown", onKeyDown);
    input.addEventListener("compositionend", onCompositionEnd);
    input.addEventListener("paste", onPaste);
    canvas.addEventListener("mousedown", onMouseDown);
    window.addEventListener("mousemove", onMouseMove);
    window.addEventListener("mouseup", onMouseUp);
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("contextmenu", (event) => event.preventDefault());
    fit();
    paint();
    input.focus({ preventScroll: true });

    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(resizeTimer);
      observer.disconnect();
      dprQuery.removeEventListener("change", onDpr);
      input.removeEventListener("keydown", onKeyDown);
      input.removeEventListener("compositionend", onCompositionEnd);
      input.removeEventListener("paste", onPaste);
      canvas.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("mousemove", onMouseMove);
      window.removeEventListener("mouseup", onMouseUp);
      canvas.removeEventListener("wheel", onWheel);
    };
  }, [endpoint]);

  return (
    <div className="terminal" ref={containerRef} onClick={() => inputRef.current?.focus({ preventScroll: true })}>
      <canvas ref={canvasRef} />
      <textarea
        ref={inputRef}
        className="terminal-input"
        aria-label="Terminal input"
        autoCapitalize="off"
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
      />
    </div>
  );
}
