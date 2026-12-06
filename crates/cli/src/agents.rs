//! Agents in the open window (docs/mcp.md): plain `anicraft-cli mcp` with the suite's `AI-MCP`
//! flag on.
//!
//! The ArtCraft Launcher's switch (Settings › AI agents) decides whether agents may use AniCraft.
//! While it names AniCraft, the window serves agents on loopback and publishes where in the
//! settings folder (craft-libs' `AgentLink`, `src/agents.rs` in the shell). Before every tool call
//! the shared live client ([`Live`]) reads that file and sends the call to the window, signed in
//! with the challenge handshake; while AniCraft is closed it follows the closed-app choice (start
//! AniCraft, work headless, or say so). With the switch off, the calls run headless inside the
//! automation roots given on the command line.
//!
//! AniCraft supplies only its own parts: the settings file ([`SETTINGS_FILE`]), its window client
//! ([`WindowLink`], AniCraft's `tools.call` over the shared control client) and its headless
//! session ([`mcp::Headless`]).

use crate::mcp::{self, Backend};
use anicraft_engine::Session;
use anicraft_engine::access::Roots;
use craft_automation::client::ControlClient;
use craft_control::agents::{
    AgentSettings, Consent, HeadlessFolders, Live, LiveConfig, Route, WhenAppClosed, Window, agents_allowed, launcher, launcher_allows, mcp_flag,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// AniCraft's id in the ArtCraft Launcher's catalog: the launcher's switch names it.
pub const APP_ID: &str = "anicraft";
/// AniCraft's name in messages and its default agent folder (`Documents/ArtCraft/Agents/AniCraft`).
pub const APP_NAME: &str = "AniCraft";
/// The agent settings in the settings folder: the control port, the folders agents may open
/// from and save to, and the closed-app choice (`craft_control::agents::AgentSettings`, camelCase).
pub const SETTINGS_FILE: &str = "agents.json";
/// The largest settings file read; the settings are a few lines.
const MAX_SETTINGS: u64 = 64 * 1024;

/// The agent settings saved in `dir`. No file is the defaults. A file that can't be read or isn't
/// the settings keeps agents out (`allowAgentControl` off), so a damaged file never lets them in
/// where the person had turned it off; the error says why.
pub fn read_settings(dir: &Path) -> (AgentSettings, Option<String>) {
    let path = dir.join(SETTINGS_FILE);
    let mut text = String::new();
    let read = match std::fs::File::open(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (AgentSettings::default(), None),
        Err(e) => Err(e.to_string()),
        Ok(file) => file
            .take(MAX_SETTINGS + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())
            .and_then(|n| if n as u64 > MAX_SETTINGS { Err(format!("longer than {} KiB", MAX_SETTINGS / 1024)) } else { Ok(()) }),
    };
    match read.and_then(|()| serde_json::from_str::<AgentSettings>(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())) {
        Ok(settings) => (settings, None),
        Err(e) => {
            let mut closed = AgentSettings::default();
            closed.allow_agent_control = false;
            (closed, Some(format!("{}: {e}; agents can't connect until it is fixed", path.display())))
        }
    }
}

/// Whether the person lets agents use AniCraft now: with the `AI-MCP` flag, the launcher's switch.
/// AniCraft had no agent consent of its own before the switch.
pub fn allowed_now() -> bool {
    agents_allowed(mcp_flag(), launcher_allows(APP_ID), false)
}

/// What the person allows now, read from AniCraft's settings folder before every call.
pub fn consent_now(dir: &Path) -> Consent {
    Consent::new(allowed_now(), read_settings(dir).0)
}

/// AniCraft's client for its open window: its `tools.call` over the shared control client, signed
/// in with the challenge handshake, so nothing derived from the token reaches a program that took
/// the port of a window that closed.
#[derive(Clone)]
pub struct WindowLink(Rc<WindowConn>);

pub struct WindowConn {
    addr: std::net::SocketAddr,
    token: String,
    client: RefCell<Option<ControlClient>>,
}

impl WindowLink {
    /// A client for `window`; it signs in on its first call.
    pub fn new(window: &Window) -> Result<WindowLink, String> {
        let addr = window.addr().parse().map_err(|e| format!("{}: {e}", window.addr()))?;
        Ok(WindowLink(Rc::new(WindowConn { addr, token: window.token.clone(), client: RefCell::new(None) })))
    }

    /// Runs one tool in the window. A call whose answer was lost is never sent again (it may have
    /// run); the next call signs in again.
    pub fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        let conn = &self.0;
        let mut client = conn.client.borrow_mut();
        if !client.as_ref().is_some_and(ControlClient::is_usable) {
            *client = None;
            let fresh = ControlClient::connect_challenged(conn.addr, &conn.token).map_err(|e| e.to_string());
            match fresh {
                Ok(c) => *client = Some(c),
                Err(e) => return Ok(mcp::text_result(&Value::String(format!("Couldn't reach the AniCraft window: {e}. Try again.")), true)),
            }
        }
        let Some(c) = client.as_mut() else {
            return Ok(mcp::text_result(&Value::String("Couldn't reach the AniCraft window. Try again.".into()), true));
        };
        match c.call("tools.call", json!({"name": name, "arguments": args})) {
            Ok(result) => Ok(result),
            Err(e) if c.is_broken() => {
                let what =
                    if mcp::tool_changes_document(name) { " It may have been made: check with anicraft_document before trying again." } else { "" };
                Ok(mcp::text_result(&Value::String(format!("The connection to AniCraft broke ({e}).{what}")), true))
            }
            Err(e) => Err(e),
        }
    }
}

/// A headless session inside the given folders, shared by the calls that route to it.
pub type HeadlessLink = Rc<RefCell<mcp::Headless>>;

/// A headless session for `folders`: no folder for a direction allows nothing that way.
pub fn headless(folders: &HeadlessFolders) -> Result<HeadlessLink, String> {
    let roots = Roots::new(&folders.read, folders.write.as_deref())?;
    Ok(Rc::new(RefCell::new(mcp::Headless { session: Session::default(), roots: Arc::new(roots) })))
}

/// The live client's settings for AniCraft with its settings in `dir`: `consent` says whether
/// agents may use it ([`consent_now`] outside tests); `read_roots` and `write_root` (the CLI's
/// automation roots) replace the agent folders for a headless session.
pub fn config(
    dir: PathBuf,
    consent: impl Fn(&Path) -> Consent + Send + Sync + 'static,
    when_closed: Option<WhenAppClosed>,
    read_roots: Vec<PathBuf>,
    write_root: Option<PathBuf>,
) -> LiveConfig<WindowLink, HeadlessLink> {
    let mut cfg = LiveConfig::new(APP_NAME, dir, consent, WindowLink::new, headless);
    cfg.when_closed = when_closed;
    cfg.read_roots = read_roots;
    cfg.write_root = write_root;
    cfg.launch = std::env::current_exe().ok().and_then(|exe| launcher(&exe, "anicraft"));
    cfg
}

/// What plain `mcp` serves: each call goes where [`Live`] sends it.
pub struct LiveBackend {
    live: Live<WindowLink, HeadlessLink>,
}

impl LiveBackend {
    pub fn new(cfg: LiveConfig<WindowLink, HeadlessLink>) -> LiveBackend {
        LiveBackend { live: Live::new(cfg) }
    }
}

/// The live server's instructions: the open window while agents may use it, otherwise a session
/// of its own.
pub const LIVE_INSTRUCTIONS: &str = "AniCraft is a 2D animation studio. While AI agents are on in the ArtCraft Launcher \
(Settings › AI agents), these tools act on the AniCraft window the person has open: every edit appears there immediately \
and can be undone with Ctrl+Z (or edit.undo). Otherwise they act on a document of their own, without a window. Every edit \
is a command: call anicraft_commands to find one (filter by words such as 'tween' or 'export'), then anicraft_run with its \
id and params, or anicraft_run_script for several in order. Frames in params are 0-based. Commands act on the current \
scene, layer, frame and selection, which anicraft_document reports (the person may change them between your calls). Use \
anicraft_render to see a frame. Commands that would lose work or replace a file refuse until params include \"confirm\": \
true; ask the person before confirming. Files can be opened and saved only inside the agent folders: agent_folders says \
which they are, and an error names them.";

impl Backend for LiveBackend {
    fn instructions(&self) -> &'static str {
        LIVE_INSTRUCTIONS
    }
    fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        match self.live.resolve() {
            Err(e) => Ok(mcp::text_result(&Value::String(e), true)),
            Ok(Route::Window(window)) => window.call(name, args),
            Ok(Route::Headless(session)) => session.borrow_mut().call(name, args),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No settings file is the defaults; one that can't be used keeps agents out and says why,
    /// so a damaged file never lets them in where the person had turned them off.
    #[test]
    fn a_damaged_settings_file_keeps_agents_out() {
        let dir = std::env::temp_dir().join(format!("anicraft-agent-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (none, problem) = read_settings(&dir);
        assert!(none.allow_agent_control && problem.is_none());
        std::fs::write(dir.join(SETTINGS_FILE), r#"{"allowAgentControl": false, "controlPort": 4"#).unwrap();
        let (damaged, problem) = read_settings(&dir);
        assert!(!damaged.allow_agent_control && problem.is_some_and(|p| p.contains(SETTINGS_FILE)));
        std::fs::write(dir.join(SETTINGS_FILE), r#"{"writeRoot": "/somewhere"}"#).unwrap();
        let (saved, problem) = read_settings(&dir);
        assert!(saved.allow_agent_control && saved.write_root == "/somewhere" && problem.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
