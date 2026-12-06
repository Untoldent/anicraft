//! Agents in the open window (docs/mcp.md): while the ArtCraft Launcher's switch names AniCraft
//! (Settings › AI agents, with the suite's `AI-MCP` flag), agents such as Claude edit this window.
//!
//! The switch, the control server with its token and challenge sign-in, and the connection file
//! `anicraft-cli mcp` finds the window by are craft-libs' (`AgentSwitch`, `AgentLink`). AniCraft
//! supplies its agent settings (`agents.json` in the settings folder, `anicraft_cli::agents`),
//! answers its own control methods (`hello`, `tools.list`, `tools.call`, as on the `--control`
//! port) and keeps every agent call inside the agent folders: the folders in the settings, or
//! `Documents/ArtCraft/Agents/AniCraft` for an empty one. The person's own work is not limited.
//! Calls run in `remote::poll` with the control port's, so they wait for the person's drag the same
//! way.

use anicraft_cli::{agents as cli_agents, control, mcp};
use anicraft_engine::access::Roots;
use craft_automation::agents::{AgentLink, AgentLinkStatus, AgentSettings, AgentSwitch, LinkProblem};
use craft_automation::control::{ControlChannel, result_reply};
use craft_ui::runtime::windows::WindowHost;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// The agents link of the open window.
pub struct Agents {
    link: AgentLink,
    switch: AgentSwitch,
    settings: AgentSettings,
    channel: Option<ControlChannel>,
    /// What agent calls may touch now; `None` while the link doesn't run.
    roots: Option<Arc<Roots>>,
    default_folder: Option<PathBuf>,
    /// Why the settings file couldn't be used (agents stay out then), shown while the switch lets
    /// them in.
    settings_problem: Option<String>,
}

impl Agents {
    /// The link for the window, keeping its token and connection file in `settings_dir`, following
    /// `switch` with `settings`.
    pub fn new(settings_dir: Option<PathBuf>, switch: AgentSwitch, settings: AgentSettings) -> Self {
        // i18n-exempt: the version string in the connection file, read by programs
        let app = format!("AniCraft {}", env!("CARGO_PKG_VERSION"));
        Self {
            link: AgentLink::new(settings_dir, app),
            switch,
            settings,
            channel: None,
            roots: None,
            default_folder: craft_control::agents::default_folder(cli_agents::APP_NAME),
            settings_problem: None,
        }
    }

    /// The link for this run: the settings folder's connection file left by a run that crashed
    /// goes, the launcher's switch is watched (a change asks for a frame), and the saved agent
    /// settings apply. A settings file that can't be read keeps agents out and says why.
    pub fn start(settings_dir: Option<PathBuf>, ctx: &egui::Context) -> Self {
        if let Some(dir) = &settings_dir {
            craft_control::agents::remove_stale_connection(dir);
        }
        let wake = ctx.clone();
        let switch = AgentSwitch::watch(cli_agents::APP_ID, move || wake.request_repaint());
        let (settings, problem) = settings_dir.as_deref().map(cli_agents::read_settings).unwrap_or_default();
        let mut agents = Self::new(settings_dir, switch, settings);
        agents.settings_problem = problem;
        agents
    }

    /// `default` replaces the default agent folder (tests).
    #[cfg(test)]
    pub fn with_default_folder(mut self, default: Option<PathBuf>) -> Self {
        self.default_folder = default;
        self
    }

    /// Where the link stands (the port agents connect on, or why they can't).
    pub fn status(&self) -> &AgentLinkStatus {
        self.link.status()
    }

    /// Brings the link in line with the switch and the settings: the control server starts, moves
    /// or stops, and the agent folders are opened again when something changed.
    pub fn sync(&mut self, ctx: &egui::Context) {
        // AniCraft had no agent consent of its own before the switch.
        let allowed = self.switch.allows(false);
        let update = self.link.sync(allowed.then_some(&self.settings), &WindowHost::of(ctx));
        if update.stopped {
            self.channel = None;
        }
        if let Some(requests) = update.requests {
            self.channel = Some(ControlChannel::new(requests));
        }
        if !update.changed {
            return;
        }
        if let Some(problem) = self.settings_problem.as_ref().filter(|_| allowed) {
            self.link.note(LinkProblem::App(problem.clone()));
        }
        if self.link.status().port.is_none() {
            self.roots = None;
            return;
        }
        let folders = self.settings.folders_with(self.default_folder.as_deref());
        let roots = Roots::new(&folders.read.into_iter().collect::<Vec<_>>(), folders.write.as_deref()).unwrap_or_else(|e| {
            // i18n-exempt: the link's note, read by logs and the agent
            self.link.note(LinkProblem::App(format!("Agents can't open or save files: {e}")));
            Roots::none()
        });
        self.roots = Some(Arc::new(roots));
    }

    /// Whether agent calls may run now: the link runs and its folders are open. Once it stops
    /// (the launcher's switch turned off), calls already queued must not run.
    pub fn accepting(&self) -> bool {
        self.channel.is_some() && self.roots.is_some()
    }

    /// The next agent tool call to queue with the control port's. `hello` and `tools.list` are
    /// answered here; a call that can't run is answered and skipped.
    pub fn next_call(&mut self) -> Option<control::Request> {
        let roots = self.roots.clone()?;
        loop {
            let req = self.channel.as_mut()?.next_request()?;
            let reply = req.reply;
            match req.method.as_str() {
                "hello" => {
                    let _ =
                        reply.send(result_reply(Ok(json!({"app": "AniCraft", "version": env!("CARGO_PKG_VERSION"), "protocol": control::PROTOCOL}))));
                }
                "tools.list" => {
                    let _ = reply.send(result_reply(Ok(mcp::tools())));
                }
                "tools.call" => {
                    let Some(name) = req.params.get("name").and_then(serde_json::Value::as_str) else {
                        // i18n-exempt: the protocol's English, read by the agent
                        let _ = reply.send(result_reply(Err("tools.call needs a tool \"name\" in params".into())));
                        continue;
                    };
                    let arguments = req.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    // The roots are the window's agent folders: a client's own are not asked for.
                    let deadline = req.deadline.unwrap_or_else(|| Instant::now() + control::REQUEST_TIMEOUT);
                    let answer: control::Reply = Box::new(move |result| {
                        let _ = reply.send(result_reply(result));
                    });
                    return Some(control::Request::new(name.to_string(), arguments, roots, deadline, answer).from_agent());
                }
                other => {
                    // i18n-exempt: the protocol's English, read by the agent
                    let _ = reply.send(result_reply(Err(format!("unknown method '{other}' (hello, tools.list, tools.call)"))));
                }
            }
        }
    }
}
