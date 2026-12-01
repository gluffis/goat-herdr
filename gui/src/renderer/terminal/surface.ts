import type {
  CursorState,
  PaneSurface,
  PopupSurface,
  SurfacePane,
  SurfacePatch,
  WireCell,
} from "../../shared/protocol";

/**
 * The client-side copy of one endpoint's active-tab surface. Full surfaces replace
 * it; patches update changed cell spans in place.
 */
export class SurfaceModel {
  width: number;
  height: number;
  cells: WireCell[];
  cursor: CursorState | null;
  hyperlinks: string[];
  panes: SurfacePane[];
  popup: PopupSurface | null;
  bootId: string;
  revision: number;
  /** Bumped on every change so views know when to repaint. */
  version = 0;

  constructor(surface: PaneSurface) {
    this.width = surface.frame.width;
    this.height = surface.frame.height;
    this.cells = surface.frame.cells;
    this.cursor = surface.frame.cursor;
    this.hyperlinks = surface.frame.hyperlinks;
    this.panes = surface.panes;
    this.popup = surface.popup;
    this.bootId = surface.boot_id;
    this.revision = surface.surface_revision;
  }

  replace(surface: PaneSurface): void {
    this.width = surface.frame.width;
    this.height = surface.frame.height;
    this.cells = surface.frame.cells;
    this.cursor = surface.frame.cursor;
    this.hyperlinks = surface.frame.hyperlinks;
    this.panes = surface.panes;
    this.popup = surface.popup;
    this.bootId = surface.boot_id;
    this.revision = surface.surface_revision;
    this.version += 1;
  }

  /**
   * Applies a patch made against this surface. Returns false (and changes nothing)
   * when the patch targets a different base; the server sends a full surface next.
   */
  applyPatch(patch: SurfacePatch): boolean {
    if (patch.boot_id !== this.bootId || patch.base_surface_revision !== this.revision) {
      return false;
    }
    for (const row of patch.rows) {
      if (row.y >= this.height || row.x + row.cells.length > this.width) return false;
    }
    for (const row of patch.rows) {
      const start = row.y * this.width + row.x;
      for (let i = 0; i < row.cells.length; i += 1) {
        this.cells[start + i] = row.cells[i] ?? null;
      }
    }
    for (const pane of patch.panes) {
      const index = this.panes.findIndex((existing) => existing.pane_id === pane.pane_id);
      if (index >= 0) this.panes[index] = pane;
    }
    this.cursor = patch.cursor;
    this.revision = patch.surface_revision;
    this.version += 1;
    return true;
  }

  cell(column: number, row: number): WireCell | undefined {
    if (column < 0 || row < 0 || column >= this.width || row >= this.height) return undefined;
    return this.cells[row * this.width + column];
  }

  /** The pane whose content area contains the surface cell, if any. */
  paneAt(column: number, row: number): SurfacePane | undefined {
    return this.panes.find(({ inner_rect: r }) =>
      column >= r.x && column < r.x + r.width && row >= r.y && row < r.y + r.height,
    );
  }

  /** Plain text of the rows, for tests and copy. */
  rowText(row: number): string {
    let text = "";
    for (let column = 0; column < this.width; column += 1) {
      const cell = this.cell(column, row);
      if (cell) text += cell[0] || " ";
    }
    return text;
  }
}
