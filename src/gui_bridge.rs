//! `goat-herdr gui-bridge`: a JSON-lines adapter between a desktop GUI and one endpoint.
//!
//! The bridge opens a client-owned shell connection (endpoint generation 1) to the
//! Local server or to one saved SSH machine, exactly as the TUI does, and translates
//! the bincode client-shell protocol to newline-delimited JSON on stdio. It adds no
//! server state and no wire messages: the GUI is one more endpoint client.
//!
//! Output lines (stdout) are objects tagged by `type`: `status`, `hello`, `snapshot`,
//! `surface`, `patch`, `notification`, `response`, `clipboard`, `title`, `bell`,
//! `error`. Input lines (stdin) are tagged the same way; see [`BridgeCommand`].
//! Cells are compacted to `[symbol, fg, bg, modifier]` arrays, with a fifth element
//! for a hyperlink index and `null` for wide-character continuation cells.

use std::collections::VecDeque;
use std::io::{self, BufRead, Write};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use interprocess::TryClone as _;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::client::endpoint::{ClientEndpointId, EndpointCatalog, ProfileId};
use crate::ipc::LocalStream;
use crate::protocol::{
    self, CellData, ClientMessage, ClientPaneInputEvent, ClientSurfaceSize, PaneSurfaceFrame,
    PaneSurfacePatch, ServerMessage,
};

/// Printed by `gui-bridge --check` and sent in `hello`; bump when the JSON shape changes
/// incompatibly.
pub(crate) const BRIDGE_PROTOCOL: &str = "goat-herdr-gui-bridge-v1";
const HEALTH_PING_INTERVAL: Duration = Duration::from_secs(5);
const INTERNAL_REQUEST_PREFIX: &str = "bridge:";
/// Exit code when an established connection drops; the GUI restarts the bridge.
const EXIT_DISCONNECTED: i32 = 3;
/// Exit code when the connection could not be opened.
const EXIT_CONNECT_FAILED: i32 = 4;

const USAGE: &str = "usage: goat-herdr gui-bridge [--check] [--endpoint local|ssh:<profile-id>] \
[--cols N] [--rows N] [--cell-width PX] [--cell-height PX]";

#[derive(Debug, PartialEq, Eq)]
struct BridgeArgs {
    endpoint: ClientEndpointId,
    cols: u16,
    rows: u16,
    cell_width_px: u32,
    cell_height_px: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedArgs {
    Check,
    Run(BridgeArgs),
}

fn parse_args(args: &[String]) -> Result<ParsedArgs, String> {
    let mut parsed = BridgeArgs {
        endpoint: ClientEndpointId::Local,
        cols: 80,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut value = |name: &str| {
            iter.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--check" => return Ok(ParsedArgs::Check),
            "--endpoint" => parsed.endpoint = parse_endpoint(&value("--endpoint")?)?,
            "--cols" => parsed.cols = parse_number(&value("--cols")?, "--cols")?,
            "--rows" => parsed.rows = parse_number(&value("--rows")?, "--rows")?,
            "--cell-width" => {
                parsed.cell_width_px = parse_number(&value("--cell-width")?, "--cell-width")?
            }
            "--cell-height" => {
                parsed.cell_height_px = parse_number(&value("--cell-height")?, "--cell-height")?
            }
            other => return Err(format!("unknown gui-bridge option {other:?}\n{USAGE}")),
        }
    }
    Ok(ParsedArgs::Run(parsed))
}

fn parse_endpoint(value: &str) -> Result<ClientEndpointId, String> {
    if value == "local" {
        return Ok(ClientEndpointId::Local);
    }
    let Some(profile) = value.strip_prefix("ssh:") else {
        return Err(format!(
            "endpoint must be `local` or `ssh:<profile-id>`, got {value:?}"
        ));
    };
    ProfileId::parse(profile)
        .map(ClientEndpointId::Ssh)
        .map_err(|error| format!("invalid profile id {profile:?}: {error}"))
}

fn parse_number<T: std::str::FromStr + Default + PartialEq>(
    value: &str,
    name: &str,
) -> Result<T, String> {
    match value.parse::<T>() {
        Ok(number) if number != T::default() => Ok(number),
        _ => Err(format!("{name} must be a positive number, got {value:?}")),
    }
}

/// One line the GUI writes to the bridge's stdin.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum BridgeCommand {
    /// The terminal area changed size.
    Resize {
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    },
    /// Semantic input for one pane, in the wire `ClientPaneInputEvent` JSON form.
    Input {
        pane_id: String,
        events: Vec<ClientPaneInputEvent>,
    },
    /// Semantic input for the active popup terminal.
    PopupInput {
        terminal_id: String,
        events: Vec<ClientPaneInputEvent>,
    },
    /// Whether the GUI window has focus.
    Focus { focused: bool },
    /// Whether this server is the one the GUI is showing. Hidden servers keep sending
    /// snapshots and notifications but no surfaces.
    SurfaceActive { active: bool },
    /// One endpoint API operation (`method` must be in `hello.methods`).
    Request {
        id: String,
        method: String,
        #[serde(default)]
        params: Option<Value>,
    },
    /// Detach and exit.
    Shutdown,
}

/// Serializes stdout lines across the reader, health, and command threads.
struct Output {
    stdout: Mutex<io::Stdout>,
}

impl Output {
    fn emit(&self, value: &Value) {
        let Ok(mut stdout) = self.stdout.lock() else {
            return;
        };
        let written = serde_json::to_writer(&mut *stdout, value)
            .map_err(io::Error::other)
            .and_then(|()| stdout.write_all(b"\n"))
            .and_then(|()| stdout.flush());
        if written.is_err() {
            // The GUI went away; nothing is left to report to.
            std::process::exit(0);
        }
    }

    fn error(&self, message: impl Into<String>) {
        self.emit(&json!({"type": "error", "message": message.into()}));
    }
}

/// Endpoint operations run one at a time per connection, so they are queued here.
#[derive(Default)]
struct RequestQueue {
    boot_id: Option<String>,
    pending: VecDeque<(String, String)>,
    in_flight: Option<String>,
    chunks: Vec<u8>,
}

impl RequestQueue {
    /// Returns the next request to send, if the lane is free and the boot is known.
    fn next_to_send(&mut self) -> Option<ClientMessage> {
        if self.in_flight.is_some() {
            return None;
        }
        let boot_id = self.boot_id.clone()?;
        let (id, request) = self.pending.pop_front()?;
        self.in_flight = Some(id);
        self.chunks.clear();
        Some(ClientMessage::ClientShellEndpointRequest { boot_id, request })
    }

    /// Accepts one response chunk; returns `(id, body)` once the final chunk arrives.
    fn accept_chunk(
        &mut self,
        request_id: &str,
        final_chunk: bool,
        data: Vec<u8>,
    ) -> Option<(String, Vec<u8>)> {
        if self.in_flight.as_deref() != Some(request_id) {
            return None;
        }
        self.chunks.extend(data);
        if !final_chunk {
            return None;
        }
        let id = self.in_flight.take()?;
        Some((id, std::mem::take(&mut self.chunks)))
    }

    /// Records the server boot. After a restart the in-flight request can never be
    /// answered, so its id is returned for the caller to fail; queued requests are
    /// sent to the new boot.
    fn set_boot(&mut self, boot_id: &str) -> Option<String> {
        if self.boot_id.as_deref() == Some(boot_id) {
            return None;
        }
        let first_boot = self.boot_id.is_none();
        self.boot_id = Some(boot_id.to_owned());
        self.chunks.clear();
        let abandoned = self.in_flight.take();
        (!first_boot).then_some(abandoned).flatten()
    }
}

struct Bridge {
    out: Output,
    writer: Mutex<LocalStream>,
    requests: Mutex<RequestQueue>,
}

impl Bridge {
    fn send(&self, message: &ClientMessage) -> io::Result<()> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| io::Error::other("endpoint writer poisoned"))?;
        protocol::write_message(&mut *writer, message).map_err(|error| match error {
            protocol::FramingError::Io(error) => error,
            other => io::Error::other(other.to_string()),
        })
    }

    fn pump_requests(&self) -> io::Result<()> {
        let next = self
            .requests
            .lock()
            .map_err(|_| io::Error::other("request queue poisoned"))?
            .next_to_send();
        match next {
            Some(message) => self.send(&message),
            None => Ok(()),
        }
    }

    fn enqueue_request(&self, id: String, method: &str, params: Option<Value>) -> io::Result<()> {
        let request = json!({
            "id": id,
            "method": method,
            "params": params.unwrap_or_else(|| json!({})),
        });
        // Validate locally: the server would otherwise treat a malformed request as a
        // protocol error on the whole connection.
        if let Err(error) = serde_json::from_value::<crate::api::schema::Request>(request.clone()) {
            self.out.emit(&json!({
                "type": "response",
                "id": id,
                "response": {"id": id, "error": {"code": "invalid_request", "message": error.to_string()}},
            }));
            return Ok(());
        }
        self.requests
            .lock()
            .map_err(|_| io::Error::other("request queue poisoned"))?
            .pending
            .push_back((id, request.to_string()));
        self.pump_requests()
    }

    fn handle_command(&self, command: BridgeCommand) -> io::Result<bool> {
        match command {
            BridgeCommand::Resize {
                cols,
                rows,
                cell_width_px,
                cell_height_px,
            } => self.send(&ClientMessage::ClientShellResize {
                cell_width_px,
                cell_height_px,
                surface_size: ClientSurfaceSize {
                    cols: cols.max(1),
                    rows: rows.max(1),
                },
                pixel_mouse: false,
            })?,
            BridgeCommand::Input { pane_id, events } => {
                self.send(&ClientMessage::ClientShellPaneInput { pane_id, events })?
            }
            BridgeCommand::PopupInput {
                terminal_id,
                events,
            } => self.send(&ClientMessage::ClientShellPopupInput {
                terminal_id,
                events,
            })?,
            BridgeCommand::Focus { focused } => {
                self.send(&ClientMessage::ClientShellFocus { focused })?
            }
            BridgeCommand::SurfaceActive { active } => self.enqueue_request(
                format!("{INTERNAL_REQUEST_PREFIX}surface"),
                "client_shell.surface.set",
                Some(json!({ "active": active })),
            )?,
            BridgeCommand::Request { id, method, params } => {
                if id.starts_with(INTERNAL_REQUEST_PREFIX) {
                    self.out.error(format!(
                        "request ids starting with {INTERNAL_REQUEST_PREFIX:?} are reserved"
                    ));
                } else {
                    self.enqueue_request(id, &method, params)?;
                }
            }
            BridgeCommand::Shutdown => return Ok(false),
        }
        Ok(true)
    }

    /// Translates one decoded server message into zero or more output lines.
    fn handle_server_message(&self, message: ServerMessage) -> io::Result<()> {
        match message {
            ServerMessage::ClientShellSnapshot(snapshot) => self.snapshot(*snapshot)?,
            ServerMessage::EndpointControl { kind, data } => {
                match crate::client::endpoint::decode_endpoint_control(&kind, &data) {
                    Ok(crate::client::endpoint::EndpointControlMessage::Snapshot(snapshot)) => {
                        self.snapshot(*snapshot)?
                    }
                    Ok(_) => {}
                    Err(error) => self.out.error(error),
                }
            }
            ServerMessage::PaneSurface(surface) => self.out.emit(&surface_json(surface)),
            ServerMessage::PaneSurfacePatch(patch) => self.out.emit(&patch_json(patch)),
            ServerMessage::SemanticNotification(notification) => self
                .out
                .emit(&json!({"type": "notification", "notification": notification})),
            ServerMessage::Notify {
                kind,
                message,
                body,
            } => self.out.emit(&json!({
                "type": "notification",
                "notification": {"kind": "Custom", "title": message, "body": body, "legacy_kind": kind},
            })),
            ServerMessage::ClientShellError { message } => self.out.error(message),
            ServerMessage::Clipboard { data } => {
                self.out.emit(&json!({"type": "clipboard", "data": data}))
            }
            ServerMessage::WindowTitle { title } => {
                self.out.emit(&json!({"type": "title", "title": title}))
            }
            ServerMessage::TerminalBell { count } => {
                self.out.emit(&json!({"type": "bell", "count": count}))
            }
            ServerMessage::ClientShellEndpointResponseChunk {
                request_id,
                final_chunk,
                data,
                ..
            } => {
                let done = self
                    .requests
                    .lock()
                    .map_err(|_| io::Error::other("request queue poisoned"))?
                    .accept_chunk(&request_id, final_chunk, data);
                if let Some((id, body)) = done {
                    if !id.starts_with(INTERNAL_REQUEST_PREFIX) {
                        let response = serde_json::from_slice::<Value>(&body).unwrap_or_else(
                            |_| Value::String(String::from_utf8_lossy(&body).into_owned()),
                        );
                        self.out
                            .emit(&json!({"type": "response", "id": id, "response": response}));
                    }
                    self.pump_requests()?;
                }
            }
            ServerMessage::ServerShutdown { reason } => {
                self.out.emit(&json!({
                    "type": "status",
                    "status": "disconnected",
                    "message": reason.unwrap_or_else(|| "server shut down".into()),
                }));
                std::process::exit(EXIT_DISCONNECTED);
            }
            // Direct-terminal, graphics-transfer, and host keyboard messages do not apply
            // to an embedding client that never shares a host terminal.
            _ => {}
        }
        Ok(())
    }

    fn snapshot(&self, snapshot: protocol::ClientShellSnapshot) -> io::Result<()> {
        let abandoned = self
            .requests
            .lock()
            .map_err(|_| io::Error::other("request queue poisoned"))?
            .set_boot(&snapshot.boot_id);
        if let Some(id) = abandoned.filter(|id| !id.starts_with(INTERNAL_REQUEST_PREFIX)) {
            self.out.emit(&json!({
                "type": "response",
                "id": id,
                "response": {"id": id, "error": {"code": "stale_boot", "message": "the server restarted before answering"}},
            }));
        }
        self.out
            .emit(&json!({"type": "snapshot", "snapshot": snapshot}));
        self.pump_requests()
    }
}

fn compact_cells(cells: &[CellData]) -> Value {
    Value::Array(
        cells
            .iter()
            .map(|cell| {
                if cell.skip {
                    return Value::Null;
                }
                let mut entry = vec![
                    Value::String(cell.symbol.clone()),
                    cell.fg.into(),
                    cell.bg.into(),
                    cell.modifier.into(),
                ];
                if let Some(link) = cell.hyperlink {
                    entry.push(link.into());
                }
                Value::Array(entry)
            })
            .collect(),
    )
}

fn surface_json(mut surface: PaneSurfaceFrame) -> Value {
    let cells = std::mem::take(&mut surface.frame.cells);
    // Kitty graphics are not rendered by the GUI yet; the byte payloads would bloat JSON.
    surface.frame.graphics.clear();
    let popup_cells = surface.popup.as_mut().map(|popup| {
        popup.frame.graphics.clear();
        std::mem::take(&mut popup.frame.cells)
    });
    let mut value = json!({"type": "surface", "surface": surface});
    value["surface"]["frame"]["cells"] = compact_cells(&cells);
    if let Some(popup_cells) = popup_cells {
        value["surface"]["popup"]["frame"]["cells"] = compact_cells(&popup_cells);
    }
    if let Some(surface) = value.get_mut("surface").and_then(Value::as_object_mut) {
        surface.remove("graphics");
    }
    value
}

fn patch_json(patch: PaneSurfacePatch) -> Value {
    json!({
        "type": "patch",
        "patch": {
            "boot_id": patch.boot_id,
            "projection_revision": patch.projection_revision,
            "base_surface_revision": patch.base_surface_revision,
            "surface_revision": patch.surface_revision,
            "rows": patch.rows.iter().map(|row| json!({
                "x": row.x,
                "y": row.y,
                "cells": compact_cells(&row.cells),
            })).collect::<Vec<_>>(),
            "panes": patch.panes,
            "cursor": patch.cursor,
        },
    })
}

fn endpoint_name(endpoint: &ClientEndpointId) -> String {
    endpoint.storage_key()
}

/// Opens the transport to `endpoint`; the returned guard keeps an SSH bridge alive.
fn connect(endpoint: &ClientEndpointId) -> io::Result<(LocalStream, Box<dyn Send>)> {
    match endpoint {
        ClientEndpointId::Local => {
            let path = crate::server::socket_paths::client_socket_path();
            // Like the TUI, start the local server when none is running, so a
            // GUI launched from a desktop menu works without a terminal.
            if !crate::server::autodetect::is_server_listening()? {
                crate::server::autodetect::spawn_server_daemon()?;
                crate::server::autodetect::wait_for_server_socket(
                    &path,
                    crate::server::autodetect::SERVER_READY_TIMEOUT,
                )?;
            }
            let stream = crate::ipc::connect_local_stream(&path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Local server is unavailable at {}: {error}", path.display()),
                )
            })?;
            Ok((stream, Box::new(())))
        }
        ClientEndpointId::Ssh(id) => {
            let profiles = EndpointCatalog::load_profiles().map_err(io::Error::other)?;
            let profile = profiles
                .iter()
                .find(|profile| &profile.id == id)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, format!("no saved machine {id}"))
                })?;
            let connected = crate::remote::connect_saved_ssh(
                profile.id.as_str(),
                &profile.target,
                &profile.session,
                Arc::new(AtomicBool::new(false)),
            )?;
            Ok((connected.stream, Box::new(connected.bridge)))
        }
    }
}

pub(crate) fn run_gui_bridge(args: &[String]) -> io::Result<()> {
    let args = match parse_args(args) {
        Ok(ParsedArgs::Check) => {
            println!("{BRIDGE_PROTOCOL}");
            return Ok(());
        }
        Ok(ParsedArgs::Run(args)) => args,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let out = Output {
        stdout: Mutex::new(io::stdout()),
    };
    let endpoint = endpoint_name(&args.endpoint);
    out.emit(&json!({"type": "status", "status": "connecting", "endpoint": endpoint}));

    let stopped = AtomicBool::new(false);
    let connected = connect(&args.endpoint).and_then(|(mut stream, guard)| {
        let negotiation = crate::client::embedded_shell_handshake(
            &mut stream,
            &crate::client::EmbeddedShellHello {
                cols: args.cols,
                rows: args.rows,
                cell_width_px: args.cell_width_px,
                cell_height_px: args.cell_height_px,
                endpoint_keybindings: true,
                mouse_capture: true,
            },
            &stopped,
        )?;
        Ok((stream, guard, negotiation))
    });
    let (stream, _guard, negotiation) = match connected {
        Ok(connected) => connected,
        Err(error) => {
            let attention = !args.endpoint.is_local()
                && crate::remote::saved_ssh_failure_needs_attention(&error);
            out.emit(&json!({
                "type": "status",
                "status": if attention { "attention" } else { "unavailable" },
                "endpoint": endpoint,
                "message": error.to_string(),
            }));
            std::process::exit(EXIT_CONNECT_FAILED);
        }
    };

    let reader = stream.try_clone()?;
    let bridge = Arc::new(Bridge {
        out,
        writer: Mutex::new(stream),
        requests: Mutex::new(RequestQueue::default()),
    });
    let mut methods = negotiation.methods();
    methods.sort();
    bridge.out.emit(&json!({
        "type": "hello",
        "protocol": BRIDGE_PROTOCOL,
        "endpoint": endpoint,
        "methods": methods,
        "surface_active_supported": negotiation.supports_surface_interest(),
    }));
    bridge
        .out
        .emit(&json!({"type": "status", "status": "online", "endpoint": endpoint}));

    let decoder = {
        let delta = negotiation.supports_capability(protocol::surface_delta::CAPABILITY);
        let scroll = negotiation.supports_capability(protocol::surface_scroll::CAPABILITY);
        let reuse = negotiation.supports_capability(protocol::surface_reuse::CAPABILITY);
        (reuse || delta || scroll).then(|| protocol::surface_reuse::Decoder::new(delta, scroll))
    };
    spawn_reader(Arc::clone(&bridge), reader, decoder, endpoint.clone())?;
    if negotiation.supports_health_check() {
        spawn_health(Arc::clone(&bridge))?;
    }

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let command = match serde_json::from_str::<BridgeCommand>(&line) {
            Ok(command) => command,
            Err(error) => {
                bridge.out.error(format!("invalid command: {error}"));
                continue;
            }
        };
        match bridge.handle_command(command) {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => disconnected(&bridge.out, &endpoint, &error.to_string()),
        }
    }
    let _ = bridge.send(&ClientMessage::Detach);
    Ok(())
}

fn disconnected(out: &Output, endpoint: &str, message: &str) -> ! {
    out.emit(&json!({
        "type": "status",
        "status": "disconnected",
        "endpoint": endpoint,
        "message": message,
    }));
    std::process::exit(EXIT_DISCONNECTED);
}

fn spawn_reader(
    bridge: Arc<Bridge>,
    mut reader: LocalStream,
    mut decoder: Option<protocol::surface_reuse::Decoder>,
    endpoint: String,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("gui-bridge-reader".into())
        .spawn(move || loop {
            let message = protocol::read_message(&mut reader, protocol::MAX_GRAPHICS_FRAME_SIZE)
                .map_err(|error| error.to_string())
                .and_then(|message| match &mut decoder {
                    Some(decoder) => decoder.decode(message),
                    None => Ok(message),
                });
            let result = match message {
                Ok(message) => bridge
                    .handle_server_message(message)
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                disconnected(&bridge.out, &endpoint, &error);
            }
        })
        .map(|_| ())
}

fn spawn_health(bridge: Arc<Bridge>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("gui-bridge-health".into())
        .spawn(move || loop {
            std::thread::sleep(HEALTH_PING_INTERVAL);
            let ping = ClientMessage::EndpointControl {
                kind: crate::protocol::endpoint::HEALTH_PING_KIND.into(),
                data: String::new(),
            };
            if bridge.send(&ping).is_err() {
                return;
            }
        })
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn parses_defaults_and_endpoints() {
        let ParsedArgs::Run(parsed) = parse_args(&[]).unwrap() else {
            panic!("expected run");
        };
        assert_eq!(parsed.endpoint, ClientEndpointId::Local);
        assert_eq!((parsed.cols, parsed.rows), (80, 24));

        let profile = "0123456789abcdef0123456789abcdef";
        let ParsedArgs::Run(parsed) = parse_args(&args(&[
            "--endpoint",
            &format!("ssh:{profile}"),
            "--cols",
            "120",
            "--rows",
            "40",
        ]))
        .unwrap() else {
            panic!("expected run");
        };
        assert_eq!(
            parsed.endpoint,
            ClientEndpointId::Ssh(ProfileId::parse(profile).unwrap())
        );
        assert_eq!((parsed.cols, parsed.rows), (120, 40));
        assert_eq!(parse_args(&args(&["--check"])).unwrap(), ParsedArgs::Check);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse_args(&args(&["--endpoint", "tcp:host"])).is_err());
        assert!(parse_args(&args(&["--cols", "0"])).is_err());
        assert!(parse_args(&args(&["--rows"])).is_err());
        assert!(parse_args(&args(&["--bogus"])).is_err());
    }

    #[test]
    fn commands_decode_wire_input_events() {
        let command: BridgeCommand = serde_json::from_str(
            r#"{"type":"input","pane_id":"w1:p1","events":[
                {"Key":{"code":{"Char":"a"},"modifiers":0,"kind":"Press","repeat_count":1,
                        "generated_text":"a","tracks_release":false}},
                {"Paste":"hello"},
                {"Mouse":{"kind":"ScrollUp","position":{"Cell":{"column":3,"row":4}},
                          "modifiers":0,"lines":1}}
            ]}"#,
        )
        .unwrap();
        let BridgeCommand::Input { pane_id, events } = command else {
            panic!("expected input");
        };
        assert_eq!(pane_id, "w1:p1");
        assert_eq!(events.len(), 3);
        assert!(matches!(
            &events[0],
            ClientPaneInputEvent::Key {
                code: protocol::ClientKeyCode::Char('a'),
                shifted_codepoint: None,
                ..
            }
        ));
        assert_eq!(events[1], ClientPaneInputEvent::Paste("hello".into()));
    }

    #[test]
    fn request_queue_sends_one_at_a_time_after_boot() {
        let mut queue = RequestQueue::default();
        queue.pending.push_back(("a".into(), "{}".into()));
        queue.pending.push_back(("b".into(), "{}".into()));
        assert!(queue.next_to_send().is_none(), "waits for a boot id");
        queue.set_boot("boot-1");
        assert!(matches!(
            queue.next_to_send(),
            Some(ClientMessage::ClientShellEndpointRequest { boot_id, .. }) if boot_id == "boot-1"
        ));
        assert!(queue.next_to_send().is_none(), "one in flight");
        assert!(queue.accept_chunk("other", true, b"x".to_vec()).is_none());
        assert!(queue
            .accept_chunk("a", false, b"{\"id\":".to_vec())
            .is_none());
        let (id, body) = queue.accept_chunk("a", true, b"\"a\"}".to_vec()).unwrap();
        assert_eq!(id, "a");
        assert_eq!(body, b"{\"id\":\"a\"}");
        assert!(queue.next_to_send().is_some());
    }

    #[test]
    fn new_boot_abandons_the_in_flight_request() {
        let mut queue = RequestQueue::default();
        assert_eq!(queue.set_boot("boot-1"), None);
        queue.pending.push_back(("a".into(), "{}".into()));
        queue.pending.push_back(("b".into(), "{}".into()));
        assert!(queue.next_to_send().is_some());
        assert_eq!(
            queue.set_boot("boot-1"),
            None,
            "same boot keeps the request"
        );
        assert_eq!(queue.set_boot("boot-2"), Some("a".into()));
        assert!(matches!(
            queue.next_to_send(),
            Some(ClientMessage::ClientShellEndpointRequest { boot_id, .. }) if boot_id == "boot-2"
        ));
    }

    #[test]
    fn cells_are_compacted() {
        let cells = vec![
            CellData {
                symbol: "a".into(),
                fg: 1,
                bg: 0,
                modifier: 1,
                skip: false,
                hyperlink: None,
            },
            CellData {
                symbol: String::new(),
                fg: 0,
                bg: 0,
                modifier: 0,
                skip: true,
                hyperlink: None,
            },
            CellData {
                symbol: "b".into(),
                fg: 0x0200_ff00,
                bg: 0,
                modifier: 0,
                skip: false,
                hyperlink: Some(2),
            },
        ];
        assert_eq!(
            compact_cells(&cells),
            json!([["a", 1, 0, 1], null, ["b", 0x0200_ff00u32, 0, 0, 2]])
        );
    }
}
