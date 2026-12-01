// Sandboxed preload: it may only require "electron", so channel names are inlined
// here and checked against the shared `IPC` table by type.
import { contextBridge, ipcRenderer, type IpcRendererEvent } from "electron";

import type { BridgeMessage, EndpointKey, HerdrApi, IPC as IpcTable, NotificationTarget, ServerInfo } from "../shared/protocol";

const IPC = {
  listServers: "servers:list",
  addServer: "servers:add",
  renameServer: "servers:rename",
  removeServer: "servers:remove",
  setServerEnabled: "servers:set-enabled",
  reconnectServer: "servers:reconnect",
  request: "bridge:request",
  sendInput: "bridge:send",
  setActive: "view:active",
  setGeometry: "view:geometry",
  readClipboard: "clipboard:read",
  writeClipboard: "clipboard:write",
  servers: "servers:changed",
  bridge: "bridge:event",
  notificationClick: "notification:click",
} as const satisfies typeof IpcTable;

function subscribe<Args extends unknown[]>(channel: string, listener: (...args: Args) => void): () => void {
  const handler = (_event: IpcRendererEvent, ...args: unknown[]) => listener(...(args as Args));
  ipcRenderer.on(channel, handler);
  return () => ipcRenderer.removeListener(channel, handler);
}

const api: HerdrApi = {
  listServers: () => ipcRenderer.invoke(IPC.listServers),
  addServer: (request) => ipcRenderer.invoke(IPC.addServer, request),
  renameServer: (key, label) => ipcRenderer.invoke(IPC.renameServer, key, label),
  removeServer: (key) => ipcRenderer.invoke(IPC.removeServer, key),
  setServerEnabled: (key, enabled) => ipcRenderer.invoke(IPC.setServerEnabled, key, enabled),
  reconnectServer: (key) => ipcRenderer.invoke(IPC.reconnectServer, key),
  request: (endpoint, method, params) => ipcRenderer.invoke(IPC.request, endpoint, method, params),
  sendInput: (endpoint, command) => ipcRenderer.send(IPC.sendInput, endpoint, command),
  setActive: (endpoint) => ipcRenderer.send(IPC.setActive, endpoint),
  setGeometry: (geometry) => ipcRenderer.send(IPC.setGeometry, geometry),
  readClipboard: () => ipcRenderer.invoke(IPC.readClipboard),
  writeClipboard: (text) => ipcRenderer.send(IPC.writeClipboard, text),
  onServers: (listener) => subscribe<[ServerInfo[]]>(IPC.servers, listener),
  onBridge: (listener) => subscribe<[EndpointKey, BridgeMessage]>(IPC.bridge, listener),
  onNotificationClick: (listener) => subscribe<[NotificationTarget]>(IPC.notificationClick, listener),
};

contextBridge.exposeInMainWorld("herdr", api);
