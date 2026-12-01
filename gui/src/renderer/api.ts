import type { ApiResponse, EndpointKey, HerdrApi, PaneInputEvent } from "../shared/protocol";
import { store } from "./store";

declare global {
  interface Window {
    herdr: HerdrApi;
  }
}

export const herdr = (): HerdrApi => window.herdr;

/** Runs one endpoint operation and surfaces failures on that server's error line. */
export async function call(endpoint: EndpointKey, method: string, params?: unknown): Promise<ApiResponse> {
  const response = await herdr().request(endpoint, method, params);
  if (response.error) {
    store.handleBridge(endpoint, { type: "error", message: `${method}: ${response.error.message}` });
  }
  return response;
}

export function sendPaneInput(endpoint: EndpointKey, paneId: string, events: PaneInputEvent[]): void {
  herdr().sendInput(endpoint, { type: "input", pane_id: paneId, events });
}

export function sendPopupInput(endpoint: EndpointKey, terminalId: string, events: PaneInputEvent[]): void {
  herdr().sendInput(endpoint, { type: "popup_input", terminal_id: terminalId, events });
}
