//! OpenAI Realtime. Reuse the connection for one goal, but build each response's context
//! explicitly. A cancelled command or a previous screen never becomes part of the next request.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use opendive_core::prompt::{instructions, question};
use opendive_core::{Ask, Model, ModelError};
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket, client_tls};

use crate::chat::picture_url;
use crate::config::{Config, Provider};
use crate::spent::{OnSpent, Spent};

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;
const POLL: Duration = Duration::from_millis(100);
const CONNECT: Duration = Duration::from_secs(15);
const IDLE: Duration = Duration::from_secs(30);
const TOTAL: Duration = Duration::from_secs(120);

pub struct RealtimeModel {
    config: Config,
    on_spent: OnSpent,
    ready: Option<Socket>,
}

impl RealtimeModel {
    pub fn over_websocket(config: Config) -> Self {
        Self {
            config,
            on_spent: Box::new(|_| {}),
            ready: None,
        }
    }

    pub fn with_spent(mut self, on_spent: impl Fn(Spent) + Send + 'static) -> Self {
        self.on_spent = Box::new(on_spent);
        self
    }

    fn open(&self, stop: &mut dyn FnMut() -> bool) -> Result<Socket, ModelError> {
        let url = self
            .config
            .realtime_url()
            .ok_or_else(|| ModelError::NotSetUp("Choose an OpenAI Realtime model with image input.".into()))?;
        let key = self
            .config
            .key()
            .ok_or_else(|| ModelError::NotSetUp("Add an OpenAI API key.".into()))?;
        let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| ModelError::NotSetUp("Check the OpenAI API key for invalid characters.".into()))?;
        auth.set_sensitive(true);
        let mut request = url.into_client_request().map_err(unreachable)?;
        request.headers_mut().insert("Authorization", auth);

        // DNS, TCP and TLS can all block. Only the handshake runs here. This thread has
        // neither a screenshot nor a goal to send if the person stops while it connects.
        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + CONNECT;
        std::thread::Builder::new()
            .name("opendive-realtime".into())
            .spawn(move || {
                let connect = || -> Result<Socket, ModelError> {
                    let addresses = ("api.openai.com", 443).to_socket_addrs().map_err(unreachable)?;
                    let tcp = addresses
                        .take_while(|_| Instant::now() < deadline)
                        .find_map(|address| TcpStream::connect_timeout(&address, Duration::from_secs(5)).ok())
                        .ok_or_else(|| ModelError::Unreachable("Could not connect to OpenAI Realtime.".into()))?;
                    tcp.set_read_timeout(Some(CONNECT)).map_err(unreachable)?;
                    tcp.set_write_timeout(Some(Duration::from_secs(5))).map_err(unreachable)?;
                    tcp.set_nodelay(true).map_err(unreachable)?;
                    // No HTTP redirects: the authorization header belongs solely to this host.
                    let (socket, _) = client_tls(request, tcp).map_err(unreachable)?;
                    let MaybeTlsStream::Rustls(stream) = socket.get_ref() else {
                        return Err(ModelError::Unreachable("Realtime requires a secure connection.".into()));
                    };
                    stream.get_ref().set_read_timeout(Some(POLL)).map_err(unreachable)?;
                    Ok(socket)
                };
                let _ = tx.send(connect());
            })
            .map_err(unreachable)?;
        loop {
            check(stop, deadline)?;
            match rx.recv_timeout(POLL) {
                Ok(result) => {
                    let mut socket = result?;
                    let hello = read(&mut socket, stop, deadline)?;
                    if hello["type"] != "session.created" {
                        return Err(ModelError::Unreadable("Missing Realtime session greeting.".into()));
                    }
                    return Ok(socket);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(error) => return Err(unreachable(error)),
            }
        }
    }

    fn exchange(&mut self, ask: &Ask<'_>, delta: &mut dyn FnMut(&str), stop: &mut dyn FnMut() -> bool) -> Result<String, ModelError> {
        let deadline = Instant::now() + TOTAL;
        check(stop, deadline)?;
        let request = json!({
            "type": "response.create",
            "response": {
                "conversation": "none",
                "output_modalities": ["text"],
                "instructions": instructions(ask.picture.size(), self.scale()),
                "input": [{
                    "type": "message", "role": "user",
                    "content": [
                        {"type":"input_text", "text": question(ask.goal, ask.controls, ask.past)},
                        {"type":"input_image", "image_url": picture_url(ask.picture)?, "detail": self.config.vision_mode.detail()}
                    ]
                }]
            }
        })
        .to_string();
        check(stop, deadline)?;
        // Only a socket that finished its previous response may be reused. On interruption
        // or error we drop it, including any bytes that were in flight.
        let mut socket = match self.ready.take() {
            Some(socket) => socket,
            None => self.open(stop)?,
        };
        check(stop, deadline)?;
        socket.send(Message::Text(request.into())).map_err(unreachable)?;
        let mut active = None;
        let mut streamed = String::new();
        let mut idle = Instant::now() + IDLE;
        loop {
            let event = match read(&mut socket, stop, deadline.min(idle)) {
                Ok(event) => event,
                Err(error) => {
                    if let Some(id) = &active {
                        let cancel = json!({"type":"response.cancel","response_id":id});
                        let _ = socket.send(Message::Text(cancel.to_string().into()));
                    }
                    return Err(error);
                }
            };
            match event["type"].as_str() {
                Some("response.created") if active.is_none() => {
                    let id = event["response"]["id"]
                        .as_str()
                        .ok_or_else(|| ModelError::Unreadable("Missing Realtime response ID.".into()))?;
                    active = Some(id.to_owned());
                }
                Some("response.output_text.delta") if active.is_some() && event["response_id"].as_str() == active.as_deref() => {
                    let part = event["delta"]
                        .as_str()
                        .ok_or_else(|| ModelError::Unreadable("Invalid Realtime text.".into()))?;
                    streamed.push_str(part);
                    delta(part);
                }
                Some("response.done") if active.is_some() && event["response"]["id"].as_str() == active.as_deref() => {
                    let response = &event["response"];
                    if let Some(spent) = Spent::on(response, Provider::OpenAi) {
                        (self.on_spent)(spent);
                    }
                    check(stop, deadline)?;
                    if response["status"] != "completed" {
                        return Err(rejected(&response["status_details"]["error"]));
                    }
                    let text: String = response["output"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|item| item["type"] == "message" && item["role"] == "assistant")
                        .flat_map(|item| item["content"].as_array().into_iter().flatten())
                        .filter(|part| part["type"] == "output_text" || part["type"] == "text")
                        .filter_map(|part| part["text"].as_str())
                        .collect();
                    if text.trim().is_empty() {
                        return Err(ModelError::Blank);
                    }
                    if let Some(rest) = text.strip_prefix(&streamed)
                        && !rest.is_empty()
                    {
                        delta(rest);
                    }
                    self.ready = Some(socket);
                    return Ok(text);
                }
                _ => continue,
            }
            idle = Instant::now() + IDLE;
        }
    }
}

impl Model for RealtimeModel {
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        self.exchange(ask, &mut |_| {}, &mut || false)
    }

    fn next_stream(&mut self, ask: &Ask<'_>, on_delta: &mut dyn FnMut(&str)) -> Result<String, ModelError> {
        self.exchange(ask, on_delta, &mut || false)
    }

    fn next_stream_until(
        &mut self,
        ask: &Ask<'_>,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        self.exchange(ask, on_delta, should_stop)
    }

    fn needs_completed_reply(&self) -> bool {
        true
    }

    fn frame_width(&self) -> u32 {
        self.config.vision_mode.frame_width()
    }
}

fn check(stop: &mut dyn FnMut() -> bool, deadline: Instant) -> Result<(), ModelError> {
    if stop() {
        return Err(ModelError::Stopped);
    }
    if Instant::now() >= deadline {
        return Err(ModelError::Unreachable("OpenAI Realtime timed out.".into()));
    }
    Ok(())
}

fn read(socket: &mut Socket, stop: &mut dyn FnMut() -> bool, deadline: Instant) -> Result<Value, ModelError> {
    loop {
        check(stop, deadline)?;
        match socket.read() {
            Ok(Message::Text(text)) => {
                let event: Value = serde_json::from_str(&text).map_err(|error| ModelError::Unreadable(error.to_string()))?;
                if event["type"] == "error" {
                    return Err(rejected(&event["error"]));
                }
                return Ok(event);
            }
            Ok(Message::Close(_)) => return Err(ModelError::Unreachable("OpenAI closed the Realtime connection.".into())),
            Ok(_) => continue,
            Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(error) => return Err(unreachable(error)),
        }
    }
}

fn unreachable(error: impl std::fmt::Display) -> ModelError {
    ModelError::Unreachable(error.to_string())
}

fn rejected(error: &Value) -> ModelError {
    // Don't repeat a server's copy of a request in the panel or logs.
    let code = error["code"]
        .as_str()
        .filter(|s| s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or("incomplete_response");
    ModelError::Unreadable(format!("OpenAI Realtime could not complete the response ({code})."))
}
