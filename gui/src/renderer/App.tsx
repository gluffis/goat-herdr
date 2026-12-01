import { useEffect, useState } from "react";

import { call, herdr } from "./api";
import { AddServerDialog } from "./components/AddServerDialog";
import { Sidebar } from "./components/Sidebar";
import { TabBar } from "./components/TabBar";
import { TerminalView } from "./components/TerminalView";
import { store, useStore } from "./store";

export function App() {
  const state = useStore();
  const [adding, setAdding] = useState(false);

  useEffect(() => {
    const api = herdr();
    void api.listServers().then((servers) => store.setServers(servers));
    const offServers = api.onServers((servers) => store.setServers(servers));
    const offBridge = api.onBridge((endpoint, message) => store.handleBridge(endpoint, message));
    const offClick = api.onNotificationClick((target) => {
      store.setActive(target.endpoint);
      api.setActive(target.endpoint);
      if (target.pane_id) void call(target.endpoint, "pane.focus", { pane_id: target.pane_id });
      else if (target.tab_id) void call(target.endpoint, "tab.focus", { tab_id: target.tab_id });
      else if (target.workspace_id) void call(target.endpoint, "workspace.focus", { workspace_id: target.workspace_id });
    });
    return () => {
      offServers();
      offBridge();
      offClick();
    };
  }, []);

  const server = state.servers.find((candidate) => candidate.key === state.active);
  const endpoint = state.endpoints.get(state.active);
  const online = server?.status === "online";

  return (
    <div className="app">
      <Sidebar state={state} onAddServer={() => setAdding(true)} />
      <main className="main">
        <TabBar endpoint={state.active} snapshot={online ? endpoint?.snapshot ?? null : null} />
        {endpoint?.lastError && (
          <div className="error-bar" role="alert">
            <span>{endpoint.lastError}</span>
            <button className="icon" aria-label="Dismiss" onClick={() => store.clearError(state.active)}>
              ×
            </button>
          </div>
        )}
        <div className="viewport">
          <TerminalView endpoint={state.active} />
          {!online && (
            <div className="viewport-overlay">
              <p className="overlay-title">{server ? server.label : "No server"}</p>
              <p>{server ? server.message || `This server is ${server.status}.` : "Add a server to get started."}</p>
              {server?.enabled && server.status !== "connecting" && (
                <button onClick={() => void herdr().reconnectServer(server.key)}>Reconnect now</button>
              )}
            </div>
          )}
        </div>
      </main>
      {adding && <AddServerDialog onClose={() => setAdding(false)} />}
    </div>
  );
}
