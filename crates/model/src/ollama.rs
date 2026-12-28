//! Models that run on this computer, through the person's own Ollama.
//!
//! Ollama copies the chat API other servers share, but is asked through its own: only there can a
//! model be told not to think first, and be given room for everything it is sent.

use opendive_core::prompt::{instructions, question};
use opendive_core::{Ask, CameraFrame, Model, ModelError, Scale, Stop, TextModel};
use serde::Serialize;
use serde_json::{Value, json};

use crate::chat::{camera_picture, picture, sightless};
use crate::codex::Offered;
use crate::settings::VisionMode;
use crate::transport::{Answer, HttpTransport, JSON, Transport};

/// Where Ollama listens unless it is told otherwise.
const ADDRESS: &str = "http://127.0.0.1:11434";

/// The tokens a model is given room for: the instructions, a full list of controls, the picture and
/// the turns so far. Ollama's own choice can be half of it, and what does not fit is cut off unsaid.
const ROOM: u32 = 8192;

/// A short first reply keeps local runs responsive; the agent can ask again from a fresh screen.
const LONGEST: u32 = 64;

/// The room a warm-up load is given, named on the load itself. A load that names no room is given
/// the model's whole window by Ollama: 262,144 tokens for qwen3.5, which took about 14 GB of commit
/// on the Windows tower and crashed it. 16,384 matches the capped serve the tower is run with.
const WARM_ROOM: u32 = 16_384;

/// Whether goals can be sent to Ollama, for the settings to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum State {
    /// Nothing answers where Ollama listens.
    Missing,
    /// Ollama has no model on this computer that can read a picture.
    NoModels,
    /// The models on this computer that can read a picture, the last one changed first.
    Ready {
        models: Vec<Offered>,
    },
    Failed {
        message: String,
    },
}

/// Asks the Ollama on this computer what it has. Nothing is sent to a model.
pub fn state() -> State {
    state_of(&HttpTransport::default())
}

/// The same over any transport.
pub fn state_of(transport: &impl Transport) -> State {
    let Ok(answer) = transport.get(&format!("{ADDRESS}/api/tags")) else {
        return State::Missing;
    };
    let tags = match answer.json() {
        Ok(tags) => tags,
        Err(error) => {
            return State::Failed {
                message: error.to_string(),
            };
        }
    };
    let models: Vec<Offered> = tags["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| !is_elsewhere(model))
        .filter_map(|model| model["name"].as_str())
        .filter(|name| reads_pictures(transport, name))
        .map(|name| Offered {
            value: name.to_owned(),
            label: name.to_owned(),
        })
        .collect();
    if models.is_empty() {
        State::NoModels
    } else {
        State::Ready { models }
    }
}

/// Whether the model only looks installed: Ollama also lists models it sends on to its own servers,
/// and a picture of the screen must not go there from a choice that says it stays here.
fn is_elsewhere(model: &Value) -> bool {
    ["remote_host", "remote_model"]
        .iter()
        .any(|name| model[name].as_str().is_some_and(|value| !value.is_empty()))
}

/// Whether Ollama says the model takes pictures. One it says nothing about is let through: an older
/// Ollama does not say, and a model that cannot is found out when it is asked.
fn reads_pictures(transport: &impl Transport, name: &str) -> bool {
    let body = json!({ "model": name }).to_string();
    let shown = transport
        .post(&format!("{ADDRESS}/api/show"), None, JSON, body.as_bytes())
        .ok()
        .and_then(|answer| answer.json().ok());
    match shown.as_ref().and_then(|shown| shown["capabilities"].as_array()) {
        Some(capabilities) => capabilities.iter().any(|capability| capability == "vision"),
        None => true,
    }
}

pub struct OllamaModel<T = HttpTransport> {
    model: String,
    transport: T,
    vision_mode: VisionMode,
}

impl OllamaModel<HttpTransport> {
    /// A model of the Ollama on this computer.
    pub fn installed(model: String) -> Self {
        Self::new(model, HttpTransport::default())
    }
}

impl<T: Transport> OllamaModel<T> {
    pub fn new(model: String, transport: T) -> Self {
        Self {
            model,
            transport,
            vision_mode: VisionMode::Detailed,
        }
    }

    pub fn with_vision_mode(mut self, vision_mode: VisionMode) -> Self {
        self.vision_mode = vision_mode;
        self
    }

    /// Loads the selected local model without sending a prompt or a picture.
    ///
    /// Ollama unloads idle models. Calling this at app startup lets model loading overlap the
    /// person's first spoken request, while the normal chat request keeps the model warm for ten
    /// minutes after use.
    pub fn warm(&self) -> Result<(), ModelError> {
        let body = json!({ "model": self.model, "keep_alive": "10m", "options": { "num_ctx": WARM_ROOM } }).to_string();
        let answer = self
            .transport
            .post(&format!("{ADDRESS}/api/generate"), None, JSON, body.as_bytes())
            .map_err(|reason| ModelError::Unreachable(format!("{reason} Check that Ollama is running.")))?;
        answer.json().map(|_| ())
    }
}

impl<T: Transport> Model for OllamaModel<T> {
    /// Qwen vision models return places on a 0-to-1000 grid even when asked for pixels.
    fn scale(&self) -> Scale {
        if self.model.to_ascii_lowercase().contains("qwen") {
            Scale::Thousandths
        } else {
            Scale::Pixels
        }
    }

    fn frame_width(&self) -> u32 {
        self.vision_mode.frame_width()
    }

    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        let mut content = question(ask.goal, ask.controls, ask.past);
        let mut images = vec![picture(ask.picture)?];
        if let Some(camera) = ask.camera {
            content.push_str("\n\nThe next image is a live camera still from the user, separate from the desktop screen.");
            images.push(camera_picture(camera, self.frame_width())?);
        }
        let body = json!({
            "model": self.model,
            "stream": false,
            "think": false,
            "keep_alive": "10m",
            "options": { "num_ctx": ROOM, "num_predict": LONGEST },
            "messages": [
                { "role": "system", "content": instructions(ask.picture.size(), self.scale()) },
                { "role": "user", "content": content, "images": images },
            ],
        });
        let answer: Answer = self
            .transport
            .post(&format!("{ADDRESS}/api/chat"), None, JSON, body.to_string().as_bytes())
            .map_err(|reason| ModelError::Unreachable(format!("{reason} Check that Ollama is running.")))?;
        let body = answer.json().map_err(sightless)?;
        body["message"]["content"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| answer.unreadable())
    }

    fn next_stream(&mut self, ask: &Ask<'_>, on_delta: &mut dyn FnMut(&str)) -> Result<String, ModelError> {
        self.next_stream_until(ask, on_delta, &mut || false)
    }

    fn next_stream_until(
        &mut self,
        ask: &Ask<'_>,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        if should_stop() {
            return Err(ModelError::Stopped);
        }
        let mut content = question(ask.goal, ask.controls, ask.past);
        let mut images = vec![picture(ask.picture)?];
        if let Some(camera) = ask.camera {
            content.push_str("\n\nThe next image is a live camera still from the user, separate from the desktop screen.");
            images.push(camera_picture(camera, self.frame_width())?);
        }
        let body = json!({
            "model": self.model,
            "stream": true,
            "think": false,
            "keep_alive": "10m",
            "options": { "num_ctx": ROOM, "num_predict": LONGEST },
            "messages": [
                { "role": "system", "content": instructions(ask.picture.size(), self.scale()) },
                { "role": "user", "content": content, "images": images },
            ],
        })
        .to_string();
        let mut pending = Vec::new();
        let mut reply = String::new();
        let mut finished = false;
        let mut failure = None;
        let answer = self
            .transport
            .post_stream_ndjson_until(
                &format!("{ADDRESS}/api/chat"),
                None,
                JSON,
                body.as_bytes(),
                &mut |chunk| {
                    pending.extend_from_slice(chunk);
                    while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        match ollama_line(&line[..end], &mut reply, on_delta) {
                            Ok(done) => finished |= done,
                            Err(error) => {
                                failure = Some(error);
                                return false;
                            }
                        }
                        if finished {
                            return false;
                        }
                    }
                    true
                },
                should_stop,
            )
            .map_err(|reason| ModelError::Unreachable(format!("{reason} Check that Ollama is running.")))?
            .ok_or(ModelError::Stopped)?;

        if let Some(error) = failure {
            return Err(error);
        }
        if !(200..300).contains(&answer.status) {
            answer.json().map_err(sightless)?;
            return Err(answer.unreadable());
        }
        if !pending.is_empty() && !finished {
            finished = ollama_line(&pending, &mut reply, on_delta)?;
        }
        if !finished {
            return Err(ModelError::Unreadable(
                "Ollama ended the stream before the answer finished.".to_owned(),
            ));
        }
        if should_stop() {
            return Err(ModelError::Stopped);
        }
        if reply.is_empty() { Err(ModelError::Blank) } else { Ok(reply) }
    }
}

impl<T: Transport + Send> TextModel for OllamaModel<T> {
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
        self.answer_text_stream_with_camera(system, prompt, camera, stop, &mut |_| {})
    }

    fn answer_text_stream_with_camera(
        &mut self,
        system: &str,
        prompt: &str,
        camera: Option<&CameraFrame>,
        stop: &Stop,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, ModelError> {
        if stop.asked() {
            return Err(ModelError::Stopped);
        }
        let user_message = match camera {
            Some(camera) => {
                let content =
                    format!("{prompt}\n\nThe next image is the latest still from the user's camera, shared for this Listen In room.");
                json!({ "role": "user", "content": content, "images": [camera_picture(camera, self.frame_width())?] })
            }
            None => json!({ "role": "user", "content": prompt }),
        };
        let body = json!({
            "model": self.model,
            "stream": true,
            "think": false,
            "keep_alive": "10m",
            "options": { "num_ctx": ROOM, "num_predict": 256 },
            "messages": [
                { "role": "system", "content": system },
                user_message,
            ],
        })
        .to_string();
        let mut pending = Vec::new();
        let mut reply = String::new();
        let mut finished = false;
        let mut failure = None;
        let answer = self
            .transport
            .post_stream_ndjson_until(
                &format!("{ADDRESS}/api/chat"),
                None,
                JSON,
                body.as_bytes(),
                &mut |chunk| {
                    pending.extend_from_slice(chunk);
                    while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        match ollama_line(&line[..end], &mut reply, on_delta) {
                            Ok(done) => finished |= done,
                            Err(error) => {
                                failure = Some(error);
                                return false;
                            }
                        }
                        if finished {
                            return false;
                        }
                    }
                    true
                },
                &mut || stop.asked(),
            )
            .map_err(|reason| ModelError::Unreachable(format!("{reason} Check that Ollama is running.")))?
            .ok_or(ModelError::Stopped)?;
        if let Some(error) = failure {
            return Err(error);
        }
        if !(200..300).contains(&answer.status) {
            answer.json().map_err(sightless)?;
            return Err(answer.unreadable());
        }
        if !pending.is_empty() && !finished {
            finished = ollama_line(&pending, &mut reply, on_delta)?;
        }
        if stop.asked() {
            return Err(ModelError::Stopped);
        }
        if !finished {
            return Err(ModelError::Unreadable(
                "Ollama ended the conversation before its answer finished.".to_owned(),
            ));
        }
        if reply.trim().is_empty() {
            Err(ModelError::Blank)
        } else {
            Ok(reply)
        }
    }
}

/// Reads one newline-delimited Ollama response and forwards only generated answer text.
fn ollama_line(line: &[u8], reply: &mut String, on_delta: &mut dyn FnMut(&str)) -> Result<bool, ModelError> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() {
        return Ok(false);
    }
    let event: Value =
        serde_json::from_slice(line).map_err(|error| ModelError::Unreadable(format!("Ollama sent invalid stream data: {error}")))?;
    if let Some(error) = event.get("error").and_then(Value::as_str) {
        return Err(ModelError::Unreadable(format!("Ollama could not finish the answer: {error}")));
    }
    if let Some(text) = event
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        && !text.is_empty()
    {
        reply.push_str(text);
        on_delta(text);
    }
    Ok(event.get("done").and_then(Value::as_bool).unwrap_or(false))
}
