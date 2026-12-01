import path from "node:path";

import { app, BrowserWindow, clipboard, ipcMain, Menu, Notification, shell } from "electron";

import type {
  AddServerRequest,
  BridgeCommand,
  BridgeMessage,
  EndpointKey,
  Geometry,
  NotificationTarget,
  ServerInfo,
} from "../shared/protocol";
import { IPC } from "../shared/protocol";
import { Machines, resolveHerdrBinary } from "./herdr";
import { ServerRegistry } from "./registry";

let window: BrowserWindow | null = null;
let registry: ServerRegistry | null = null;

function send(channel: string, ...args: unknown[]): void {
  if (window && !window.isDestroyed()) window.webContents.send(channel, ...args);
}

function showNotification(endpoint: EndpointKey, message: Extract<BridgeMessage, { type: "notification" }>): void {
  if (!Notification.isSupported() || !registry) return;
  const viewing = window?.isFocused() && registry.activeEndpoint === endpoint;
  if (viewing) return;
  const { notification } = message;
  const server = registry.label(endpoint);
  const toast = new Notification({
    title: notification.title,
    body: [server, notification.body].filter(Boolean).join(" · "),
    silent: false,
  });
  toast.on("click", () => {
    if (!window) return;
    if (window.isMinimized()) window.restore();
    window.show();
    window.focus();
    const target: NotificationTarget = {
      endpoint,
      workspace_id: notification.workspace_id,
      tab_id: notification.tab_id,
      pane_id: notification.pane_id,
    };
    send(IPC.notificationClick, target);
  });
  toast.show();
}

function onBridgeMessage(endpoint: EndpointKey, message: BridgeMessage): void {
  switch (message.type) {
    case "notification":
      showNotification(endpoint, message);
      break;
    case "clipboard":
      // OSC 52 from a pane on the server the person is looking at.
      if (registry?.activeEndpoint === endpoint) {
        clipboard.writeText(Buffer.from(message.data, "base64").toString("utf8"));
      }
      return;
    case "title":
      if (registry?.activeEndpoint === endpoint && window) {
        window.setTitle(message.title ? `${message.title} — goat-herdr` : "goat-herdr");
      }
      return;
    default:
      break;
  }
  send(IPC.bridge, endpoint, message);
}

function createWindow(): BrowserWindow {
  const win = new BrowserWindow({
    width: 1280,
    height: 820,
    minWidth: 640,
    minHeight: 400,
    title: "goat-herdr",
    backgroundColor: "#16181d",
    webPreferences: {
      preload: path.join(__dirname, "../preload/preload.js"),
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
      spellcheck: false,
    },
  });
  void win.loadFile(path.join(__dirname, "../../renderer/index.html"));
  // Links open in the system browser, never inside the app.
  win.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//.test(url)) void shell.openExternal(url);
    return { action: "deny" };
  });
  win.webContents.on("will-navigate", (event, url) => {
    if (url !== win.webContents.getURL()) event.preventDefault();
  });
  win.on("focus", () => registry?.setFocused(true));
  win.on("blur", () => registry?.setFocused(false));
  return win;
}

function registerIpc(reg: ServerRegistry, machines: Machines): void {
  const machineId = (key: EndpointKey): string => {
    if (!key.startsWith("ssh:")) throw new Error("only saved SSH machines can be changed");
    return key.slice(4);
  };
  ipcMain.handle(IPC.listServers, (): ServerInfo[] => reg.list());
  ipcMain.handle(IPC.addServer, async (_event, request: AddServerRequest) => {
    await machines.add(request.target.trim(), request.label?.trim() || undefined, request.session?.trim() || undefined);
    await reg.reload();
  });
  ipcMain.handle(IPC.renameServer, async (_event, key: EndpointKey, label: string) => {
    await machines.rename(machineId(key), label.trim());
    await reg.reload();
  });
  ipcMain.handle(IPC.removeServer, async (_event, key: EndpointKey) => {
    await machines.remove(machineId(key));
    await reg.reload();
  });
  ipcMain.handle(IPC.setServerEnabled, async (_event, key: EndpointKey, enabled: boolean) => {
    await machines.setEnabled(machineId(key), enabled);
    await reg.reload();
  });
  ipcMain.handle(IPC.reconnectServer, (_event, key: EndpointKey) => reg.reconnect(key));
  ipcMain.handle(IPC.request, (_event, endpoint: EndpointKey, method: string, params?: unknown) =>
    reg.request(endpoint, method, params),
  );
  ipcMain.on(IPC.sendInput, (_event, endpoint: EndpointKey, command: BridgeCommand) => {
    // Requests go through `request` so their responses are routed back.
    if (command.type === "request" || command.type === "shutdown") return;
    reg.send(endpoint, command);
  });
  ipcMain.on(IPC.setActive, (_event, endpoint: EndpointKey) => reg.setActive(endpoint));
  ipcMain.on(IPC.setGeometry, (_event, geometry: Geometry) => reg.setGeometry(geometry));
  ipcMain.handle(IPC.readClipboard, () => clipboard.readText());
  ipcMain.on(IPC.writeClipboard, (_event, text: string) => clipboard.writeText(text));
}

async function main(): Promise<void> {
  await app.whenReady();
  const template: Electron.MenuItemConstructorOptions[] = [
    { role: "editMenu" },
    {
      label: "View",
      submenu: [{ role: "reload" }, { role: "toggleDevTools" }, { type: "separator" }, { role: "togglefullscreen" }],
    },
  ];
  if (process.platform === "darwin") template.unshift({ role: "appMenu" });
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
  const bin = resolveHerdrBinary();
  const machines = new Machines(bin);
  const reg = new ServerRegistry(bin, machines, {
    serversChanged: (servers) => send(IPC.servers, servers),
    bridgeMessage: onBridgeMessage,
  });
  registry = reg;
  registerIpc(reg, machines);
  window = createWindow();
  window.on("closed", () => {
    window = null;
  });
  await reg.reload();
  app.on("window-all-closed", () => {
    reg.dispose();
    app.quit();
  });
  app.on("before-quit", () => reg.dispose());
}

void main();
