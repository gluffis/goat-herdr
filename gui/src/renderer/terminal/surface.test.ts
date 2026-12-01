import { describe, expect, it } from "vitest";

import type { PaneSurface, SurfacePatch, WireCell } from "../../shared/protocol";
import { SurfaceModel } from "./surface";

const cell = (symbol: string): WireCell => [symbol, 0, 0, 0];

function surface(text: string[], revision = 1): PaneSurface {
  const width = text[0]!.length;
  return {
    boot_id: "boot",
    projection_revision: 1,
    surface_revision: revision,
    frame: { cells: text.join("").split("").map(cell), width, height: text.length, cursor: null, hyperlinks: [] },
    panes: [
      {
        pane_id: "w1:p1",
        content_revision: 1,
        rect: { x: 0, y: 0, width, height: text.length },
        inner_rect: { x: 1, y: 1, width: width - 2, height: text.length - 2 },
        scrollbar_rect: null,
        scroll: null,
        focused: true,
        mouse_reporting: false,
        alternate_screen_active: false,
      },
    ],
    popup: null,
  };
}

function patch(base: number, rows: SurfacePatch["rows"]): SurfacePatch {
  return {
    boot_id: "boot",
    projection_revision: 1,
    base_surface_revision: base,
    surface_revision: base + 1,
    rows,
    panes: [],
    cursor: { x: 2, y: 1, visible: true, shape: 0 },
  };
}

describe("SurfaceModel", () => {
  it("applies patches made against its revision", () => {
    const model = new SurfaceModel(surface(["+---+", "|   |", "+---+"]));
    expect(model.applyPatch(patch(1, [{ x: 1, y: 1, cells: [cell("h"), cell("i")] }]))).toBe(true);
    expect(model.rowText(1)).toBe("|hi |");
    expect(model.revision).toBe(2);
    expect(model.cursor).toEqual({ x: 2, y: 1, visible: true, shape: 0 });
    expect(model.version).toBe(1);
  });

  it("rejects patches against another base without changing anything", () => {
    const model = new SurfaceModel(surface(["abc", "def", "ghi"]));
    expect(model.applyPatch(patch(5, [{ x: 0, y: 0, cells: [cell("X")] }]))).toBe(false);
    expect(model.rowText(0)).toBe("abc");
    expect(model.applyPatch(patch(1, [{ x: 2, y: 0, cells: [cell("X"), cell("Y")] }]))).toBe(false);
    expect(model.rowText(0)).toBe("abc");
    expect(model.version).toBe(0);
  });

  it("finds panes by their content rect", () => {
    const model = new SurfaceModel(surface(["+---+", "|   |", "+---+"]));
    expect(model.paneAt(2, 1)?.pane_id).toBe("w1:p1");
    expect(model.paneAt(0, 0)).toBeUndefined();
  });

  it("treats continuation cells as part of the wide glyph", () => {
    const model = new SurfaceModel(surface(["ab", "cd"]));
    model.cells[0] = ["界", 0, 0, 0];
    model.cells[1] = null;
    expect(model.rowText(0)).toBe("界");
  });
});
