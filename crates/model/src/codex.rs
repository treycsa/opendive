//! A ChatGPT subscription, asked through the person's own Codex: the program of OpenAI's that
//! they installed and signed in to. No key is used, and nothing is charged to one.
//!
//! Codex is run as `codex app-server`, which takes one JSON message a line and answers the same
//! way. It signs in by itself: opendive asks it what kind of account it has, and never sees or
//! reads what it signs in with.
//!
//! Codex is made to carry out work of its own on a computer. Here it may only answer: what it
//! could act with is turned off ([`LOCKED`] and `Client::ask`), and if it starts on anything
//! but an answer all the same, the turn is ended. The answer is command lines, as from any other
//! model, and opendive alone carries them out.
//!
//! The running program is the [`Wire`] trait, so tests never need Codex.

mod process;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use opendive_core::prompt::{instructions, question};
use opendive_core::{Ask, CameraFrame, Model, ModelError, Scale, Stop, TextModel};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub use process::{Process, find, find_in};

use crate::chat::{camera_url, picture_url};

/// The longest Codex may take to answer anything but a goal's turn.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest one turn may take, as for a model asked over the network.
const TURN_TIMEOUT: Duration = Duration::from_secs(120);

/// How often a wait for Codex looks whether the run was asked to stop.
const GLANCE: Duration = Duration::from_millis(100);

/// What Codex may do in a turn: think, and write its answer. Anything else is acting.
const ALLOWED: [&str; 4] = ["userMessage", "reasoning", "plan", "agentMessage"];

/// What to do when Codex is not there.
const INSTALL: &str = "Codex was not found. Install it, run codex login, then try again.";

/// What to do when Codex has no ChatGPT account.
const SIGN_IN: &str = "Run codex login in a terminal and choose to sign in with ChatGPT.";

/// The settings Codex is started with, over the person's own: everything it could act with, or
/// that would put the words of something else before the model, is off. A version of Codex that
/// does not know one of them passes it over.
pub const LOCKED: &[&str] = &[
    "web_search=disabled",
    "notify=[]",
    "project_doc_max_bytes=0",
    "include_environment_context=false",
    "include_permissions_instructions=false",
    "skills.include_instructions=false",
    "skills.bundled.enabled=false",
    "features.shell_tool=false",
    "features.unified_exec=false",
    "features.apps=false",
    "features.plugins=false",
    "features.hooks=false",
    "features.browser_use=false",
    "features.browser_use_external=false",
    "features.in_app_browser=false",
    "features.computer_use=false",
    "features.image_generation=false",
    "features.view_image=false",
    "features.multi_agent=false",
    "features.multi_agent_v2=false",
    "features.memories=false",
    "features.goals=false",
    "features.tool_suggest=false",
    "features.skill_search=false",
];

/// Messages to a running Codex and back.
pub trait Wire {
    /// `Err` is why it could not be sent, in words for a person.
    fn send(&mut self, message: &Value) -> Result<(), String>;

    /// The next message, or nothing when none came within `wait`. `Err` once Codex has ended.
    fn receive(&mut self, wait: Duration) -> Result<Option<Value>, String>;
}

/// A model the person's ChatGPT plan offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offered {
    /// What Codex calls it.
    pub value: String,
    /// What a person calls it.
    pub label: String,
}

/// Whether goals can be sent through Codex, for the settings to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum State {
    /// Codex is not on this computer, or not where programs usually are.
    Missing,
    SignedOut,
    /// Codex is signed in with something that is paid for by use, such as an API key.
    OtherAccount,
    /// Signed in with ChatGPT. The first model is the usual one.
    Ready {
        models: Vec<Offered>,
    },
    Failed {
        message: String,
    },
}

/// Looks for Codex on this computer and asks it who is signed in. Nothing is sent to a model.
pub fn state() -> State {
    match find() {
        None => State::Missing,
        Some(file) => state_of(Process::start(&file)),
    }
}

/// The same for a Codex that was started, or could not be.
pub fn state_of<W: Wire>(started: Result<W, String>) -> State {
    let stop = Stop::default();
    let asked = started.map_err(ModelError::Codex).and_then(|wire| {
        let mut client = Client::over(wire, &stop)?;
        Ok(match client.account(&stop)? {
            Account::ChatGpt => State::Ready {
                models: client.models(&stop)?,
            },
            Account::Other => State::OtherAccount,
            Account::None => State::SignedOut,
        })
    });
    asked.unwrap_or_else(|error| State::Failed {
        message: error.to_string(),
    })
}

/// Starts a Codex to ask.
type Start<W> = Box<dyn FnMut() -> Result<W, ModelError> + Send>;

pub struct CodexModel<W = Process> {
    /// The model to ask for. Nothing means the plan's usual one.
    model: Option<String>,
    start: Start<W>,
    stop: Stop,
    /// The Codex that answered the last turn, and the model it is asked for.
    running: Option<(Client<W>, String)>,
}

impl CodexModel<Process> {
    /// The Codex installed on this computer. It is started by the first turn, and ends with this.
    pub fn installed(model: Option<String>) -> Self {
        Self::new(model, || {
            let file = find().ok_or_else(|| ModelError::NotSetUp(INSTALL.into()))?;
            Process::start(&file).map_err(ModelError::Codex)
        })
    }
}

impl<W: Wire> CodexModel<W> {
    pub fn new(model: Option<String>, start: impl FnMut() -> Result<W, ModelError> + Send + 'static) -> Self {
        Self {
            model,
            start: Box::new(start),
            stop: Stop::default(),
            running: None,
        }
    }

    /// Ends a turn that is being answered as soon as `stop` is asked.
    pub fn with_stop(mut self, stop: Stop) -> Self {
        self.stop = stop;
        self
    }

    /// Starts Codex, and goes no further without a ChatGPT account: any other is paid by use.
    fn connect(&mut self) -> Result<(Client<W>, String), ModelError> {
        let mut client = Client::over((self.start)()?, &self.stop)?;
        match client.account(&self.stop)? {
            Account::ChatGpt => {}
            Account::Other => return Err(ModelError::NotSetUp(format!("Codex is not signed in with ChatGPT. {SIGN_IN}"))),
            Account::None => return Err(ModelError::NotSetUp(format!("Codex is not signed in. {SIGN_IN}"))),
        }
        // The model in Codex's own settings is not used: the plan may not offer it.
        let mut offered = client.models(&self.stop)?.into_iter().map(|model| model.value);
        let model = match &self.model {
            None => offered
                .next()
                .ok_or_else(|| ModelError::Codex("your plan has no model that supports images.".into()))?,
            Some(name) => offered
                .find(|value| value == name)
                .ok_or_else(|| ModelError::Codex(format!("your plan does not offer {name}. Pick another model in the settings.")))?,
        };
        Ok((client, model))
    }
}

impl<W: Wire> Model for CodexModel<W> {
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        let (mut client, model) = match self.running.take() {
            Some(running) => running,
            None => self.connect()?,
        };
        // After a failure Codex is let go, and the next turn starts another.
        let reply = client.ask(&model, ask, &self.stop)?;
        self.running = Some((client, model));
        Ok(reply)
    }
}

impl<W: Wire + Send> TextModel for CodexModel<W> {
    fn answer_text(&mut self, system: &str, prompt: &str, stop: &Stop) -> Result<String, ModelError> {
        self.answer_text_with_camera(system, prompt, None, stop)
    }

    fn answer_text_with_camera(
        &mut self,
        system: &str,
        prompt: &str,
        camera: Option<&CameraFrame>,
        stop: &Stop,
    ) -> Result<String, ModelError> {
        if stop.asked() {
            return Err(ModelError::Stopped);
        }
        self.stop = stop.clone();
        let (mut client, model) = match self.running.take() {
            Some(running) => running,
            None => self.connect()?,
        };
        let reply = client.ask_text(&model, system, prompt, camera, stop);
        if reply.is_ok() {
            self.running = Some((client, model));
        }
        reply
    }
}

/// What Codex is signed in with.
enum Account {
    ChatGpt,
    Other,
    None,
}

/// One running Codex, and what was said to it so far.
struct Client<W> {
    wire: W,
    /// How many requests were sent: each is answered by its number.
    sent: u64,
    /// What Codex told of while an answer was waited for, oldest first.
    told: VecDeque<Value>,
}

impl<W: Wire> Client<W> {
    fn over(wire: W, stop: &Stop) -> Result<Self, ModelError> {
        let mut client = Self {
            wire,
            sent: 0,
            told: VecDeque::new(),
        };
        client.request(
            "initialize",
            json!({
                "clientInfo": { "name": "opendive", "title": "opendive", "version": env!("CARGO_PKG_VERSION") },
                // `environments`, which takes the computer away from a thread, is only read with this.
                "capabilities": { "experimentalApi": true },
            }),
            stop,
        )?;
        client.send(&json!({ "method": "initialized" }))?;
        Ok(client)
    }

    /// What Codex is signed in with. It answers with the kind of account, and no secret.
    fn account(&mut self, stop: &Stop) -> Result<Account, ModelError> {
        let answer = self.request("account/read", json!({}), stop)?;
        Ok(match answer.pointer("/account/type").and_then(Value::as_str) {
            Some("chatgpt") => Account::ChatGpt,
            Some(_) => Account::Other,
            None => Account::None,
        })
    }

    /// The models the plan offers that can read a picture, the usual one first.
    fn models(&mut self, stop: &Stop) -> Result<Vec<Offered>, ModelError> {
        let answer = self.request("model/list", json!({}), stop)?;
        let reads_pictures = |model: &&Value| {
            let kinds = model["inputModalities"].as_array();
            kinds.is_some_and(|kinds| kinds.iter().any(|kind| kind == "image"))
        };
        let mut models: Vec<&Value> = answer["data"].as_array().into_iter().flatten().filter(reads_pictures).collect();
        // Sorting keeps the rest in the order Codex lists them.
        models.sort_by_key(|model| model["isDefault"] != true);
        let offered = models.into_iter().filter_map(|model| {
            let value = model["model"].as_str()?;
            Some(Offered {
                value: value.to_owned(),
                label: model["displayName"].as_str().unwrap_or(value).to_owned(),
            })
        });
        Ok(offered.collect())
    }

    /// Every MCP server in the person's own settings, turned off.
    fn servers_off(&mut self, stop: &Stop) -> Result<Value, ModelError> {
        let answer = self.request("config/read", json!({}), stop)?;
        let config = answer["config"]
            .as_object()
            .ok_or_else(|| ModelError::Codex("its settings could not be read, so its tools cannot be turned off.".into()))?;
        let servers = config.get("mcp_servers").and_then(Value::as_object);
        let off: Map<String, Value> = servers
            .into_iter()
            .flat_map(Map::keys)
            .map(|name| (name.clone(), json!({ "enabled": false })))
            .collect();
        Ok(Value::Object(off))
    }

    /// One turn: a new thread, which Codex does not keep, with everything the model needs in it.
    fn ask(&mut self, model: &str, ask: &Ask<'_>, stop: &Stop) -> Result<String, ModelError> {
        let picture = picture_url(ask.picture)?;
        let camera = ask.camera.map(|camera| camera_url(camera, ask.picture.size().width)).transpose()?;
        let mut input = vec![
            json!({ "type": "text", "text": question(ask.goal, ask.controls, ask.past), "text_elements": [] }),
            json!({ "type": "image", "url": picture, "detail": "high" }),
        ];
        if let Some(camera) = camera {
            input.push(json!({
                "type": "text",
                "text": "The next image is a live camera still from the user, separate from the desktop screen.",
                "text_elements": []
            }));
            input.push(json!({ "type": "image", "url": camera, "detail": "high" }));
        }
        let servers = self.servers_off(stop)?;
        let started = self.request(
            "thread/start",
            json!({
                "model": model,
                "modelProvider": "openai",
                "baseInstructions": instructions(ask.picture.size(), Scale::Pixels),
                "ephemeral": true,
                // Codex has no computer to act on, could only read if it had, and nobody to ask for more.
                "environments": [],
                "sandbox": "read-only",
                "approvalPolicy": "never",
                "config": { "mcp_servers": servers },
            }),
            stop,
        )?;
        let thread = id_in(&started, "thread")?;
        let started = self.request(
            "turn/start",
            json!({
                "threadId": thread,
                // The next commands are a small step, and the person is waiting for them.
                "effort": "low",
                "input": input,
            }),
            stop,
        )?;
        let turn = id_in(&started, "turn")?;
        let reply = self.reply(&thread, stop);
        if reply.is_err() {
            // It may still be at work. Codex is let go next, so nobody waits for the answer.
            self.sent += 1;
            let params = json!({ "threadId": thread, "turnId": turn });
            let _ = self.send(&json!({ "id": self.sent, "method": "turn/interrupt", "params": params }));
        }
        reply
    }

    /// One public conversation answer with no image or computer environment.
    fn ask_text(
        &mut self,
        model: &str,
        system: &str,
        prompt: &str,
        camera: Option<&CameraFrame>,
        stop: &Stop,
    ) -> Result<String, ModelError> {
        let servers = self.servers_off(stop)?;
        let started = self.request(
            "thread/start",
            json!({
                "model": model,
                "modelProvider": "openai",
                "baseInstructions": system,
                "ephemeral": true,
                "environments": [],
                "sandbox": "read-only",
                "approvalPolicy": "never",
                "config": { "mcp_servers": servers },
            }),
            stop,
        )?;
        let thread = id_in(&started, "thread")?;
        let mut input = vec![json!({ "type": "text", "text": prompt, "text_elements": [] })];
        if let Some(camera) = camera {
            input.push(json!({
                "type": "text",
                "text": "The next image is the latest still from the user's camera, shared for this Listen In room.",
                "text_elements": []
            }));
            input.push(json!({ "type": "image", "url": camera_url(camera, 1280)?, "detail": "high" }));
        }
        let started = self.request(
            "turn/start",
            json!({
                "threadId": thread,
                "effort": "low",
                "input": input,
            }),
            stop,
        )?;
        let turn = id_in(&started, "turn")?;
        let reply = self.reply(&thread, stop);
        if reply.is_err() {
            self.sent += 1;
            let params = json!({ "threadId": thread, "turnId": turn });
            let _ = self.send(&json!({ "id": self.sent, "method": "turn/interrupt", "params": params }));
        }
        reply
    }

    /// Waits for the turn to end. The reply is the last thing written in it: what came before
    /// was said on the way there.
    fn reply(&mut self, thread: &str, stop: &Stop) -> Result<String, ModelError> {
        let until = Instant::now() + TURN_TIMEOUT;
        let mut reply = String::new();
        loop {
            let message = match self.told.pop_front() {
                Some(message) => message,
                None => self.receive(until, stop)?,
            };
            let params = &message["params"];
            if params["threadId"] != thread {
                continue;
            }
            match message["method"].as_str().unwrap_or_default() {
                "item/started" | "item/completed" => {
                    let item = &params["item"];
                    let kind = item["type"].as_str().unwrap_or("unknown");
                    if !ALLOWED.contains(&kind) {
                        return Err(not_allowed(kind));
                    }
                    if let ("agentMessage", Some(text)) = (kind, item["text"].as_str()) {
                        text.clone_into(&mut reply);
                    }
                }
                // Every server was turned off, so one that starts is one opendive does not know of.
                "mcpServer/startupStatus/updated" => return Err(not_allowed("MCP server")),
                "turn/completed" => {
                    return match params.pointer("/turn/status").and_then(Value::as_str) {
                        Some("completed") if reply.trim().is_empty() => Err(ModelError::Unreadable("the answer was empty".into())),
                        Some("completed") => Ok(reply),
                        _ => Err(ModelError::Codex(reason(&params["turn"]["error"]))),
                    };
                }
                _ => {}
            }
        }
    }

    /// Sends a request and waits for its answer. What Codex tells of meanwhile is kept.
    fn request(&mut self, method: &str, params: Value, stop: &Stop) -> Result<Value, ModelError> {
        self.sent += 1;
        let id = self.sent;
        self.send(&json!({ "id": id, "method": method, "params": params }))?;
        let until = Instant::now() + ANSWER_TIMEOUT;
        loop {
            let mut message = self.receive(until, stop)?;
            if message.get("method").is_some() {
                self.told.push_back(message);
            } else if message["id"] == id {
                return match message.get("error") {
                    Some(error) => Err(ModelError::Codex(reason(error))),
                    None => Ok(message["result"].take()),
                };
            }
        }
    }

    /// The next answer, or thing told of. What Codex asks for is refused here: it asks to run
    /// something, to change something, or to be told more, and it is given none of them.
    fn receive(&mut self, until: Instant, stop: &Stop) -> Result<Value, ModelError> {
        loop {
            if stop.asked() {
                return Err(ModelError::Stopped);
            }
            if Instant::now() >= until {
                return Err(ModelError::Codex("it took too long.".into()));
            }
            let Some(message) = self.wire.receive(GLANCE).map_err(ModelError::Codex)? else {
                continue;
            };
            let (Some(id), Some(_)) = (message.get("id"), message.get("method")) else {
                return Ok(message);
            };
            self.send(&json!({ "id": id, "error": { "code": -32601, "message": "Not allowed here. Answer in text." } }))?;
        }
    }

    fn send(&mut self, message: &Value) -> Result<(), ModelError> {
        self.wire.send(message).map_err(ModelError::Codex)
    }
}

fn id_in(answer: &Value, what: &str) -> Result<String, ModelError> {
    answer[what]["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| ModelError::Codex(format!("it started no {what}.")))
}

fn not_allowed(kind: &str) -> ModelError {
    ModelError::Codex(format!("it tried to do something other than answer ({kind}), so it was stopped."))
}

/// Why Codex failed. Its message may be the JSON its own server answered with.
fn reason(error: &Value) -> String {
    let Some(message) = error["message"].as_str() else {
        return match error {
            Value::Null => "it stopped without an answer and gave no reason.".to_owned(),
            error => format!("it failed with {error}."),
        };
    };
    let inside: Value = serde_json::from_str(message).unwrap_or_default();
    let said = inside.pointer("/error/message").or_else(|| inside.get("detail"));
    said.and_then(Value::as_str).unwrap_or(message).to_owned()
}
