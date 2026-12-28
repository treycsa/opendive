//! One question to a chat endpoint: the instructions, what has happened so far, and the picture.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use opendive_core::prompt::{instructions, question};
use opendive_core::{Ask, CameraFrame, Frame, Model, ModelError, Scale, Stop, TextModel};
use serde_json::{Value, json};

use crate::config::Config;
use crate::spent::{OnSpent, Spent};
use crate::transport::{HttpTransport, JSON, Transport};

/// How finely the picture is kept, from 1 to 100. Small text must stay readable.
const PICTURE_QUALITY: u8 = 85;

pub struct ChatModel<T = HttpTransport> {
    config: Config,
    transport: T,
    on_spent: OnSpent,
}

impl ChatModel<HttpTransport> {
    /// A model reached over the real network.
    pub fn over_http(config: Config) -> Self {
        Self::new(config, HttpTransport::default())
    }
}

impl<T: Transport> ChatModel<T> {
    pub fn new(config: Config, transport: T) -> Self {
        Self {
            config,
            transport,
            on_spent: Box::new(|_| {}),
        }
    }

    /// Calls `on_spent` with what each answer cost, even when its words cannot be used.
    pub fn with_spent(mut self, on_spent: impl Fn(Spent) + Send + 'static) -> Self {
        self.on_spent = Box::new(on_spent);
        self
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    fn body(&self, ask: &Ask<'_>) -> Result<Value, ModelError> {
        let mut content = vec![
            json!({ "type": "text", "text": question(ask.goal, ask.controls, ask.past) }),
            // "high" keeps the picture at its own size, so a pixel the model names is a pixel of it.
            json!({ "type": "image_url", "image_url": { "url": picture_url(ask.picture)?, "detail": self.config.vision_mode.detail() } }),
        ];
        if let Some(camera) = ask.camera {
            content.push(
                json!({ "type": "text", "text": "The next image is a live camera still from the user, separate from the desktop screen." }),
            );
            content.push(json!({
                "type": "image_url",
                "image_url": {
                    "url": camera_url(camera, self.config.vision_mode.frame_width())?,
                    "detail": self.config.vision_mode.detail()
                }
            }));
        }
        Ok(json!({
            "model": self.config.model,
            "messages": [
                { "role": "system", "content": instructions(ask.picture.size(), self.scale()) },
                { "role": "user", "content": content },
            ],
        }))
    }
}

impl<T: Transport> Model for ChatModel<T> {
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        let body = self.body(ask)?.to_string();
        let answer = self
            .transport
            .post(&self.config.url, self.config.key(), JSON, body.as_bytes())
            .map_err(ModelError::Unreachable)?;
        let body = answer.json().map_err(sightless)?;
        if let Some(spent) = Spent::on(&body, self.config.provider) {
            (self.on_spent)(spent);
        }
        reply_text(&body).ok_or_else(|| answer.unreadable())
    }

    fn frame_width(&self) -> u32 {
        self.config.vision_mode.frame_width()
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
        let mut request = self.body(ask)?;
        request["stream"] = Value::Bool(true);
        let bytes = request.to_string();
        let mut stream = SseReply::default();
        let mut parse_error = None;
        let answer = self
            .transport
            .post_stream_until(
                &self.config.url,
                self.config.key(),
                JSON,
                bytes.as_bytes(),
                &mut |chunk| {
                    if parse_error.is_none()
                        && let Err(error) = stream.push(chunk, on_delta)
                    {
                        parse_error = Some(error);
                    }
                    parse_error.is_none() && !stream.done
                },
                should_stop,
            )
            .map_err(ModelError::Unreachable)?
            .ok_or(ModelError::Stopped)?;

        if let Some(error) = parse_error {
            return Err(error);
        }
        if should_stop() {
            return Err(ModelError::Stopped);
        }
        if !(200..300).contains(&answer.status) {
            return match answer.json() {
                Err(error) => Err(sightless(error)),
                Ok(_) => Err(answer.unreadable()),
            };
        }

        // A custom Transport may not implement streaming. Its default sends one complete JSON
        // response through the callback, which remains a valid compatibility path.
        if !stream.saw_sse && !answer.body.is_empty() {
            let body = answer.json().map_err(sightless)?;
            if let Some(spent) = Spent::on(&body, self.config.provider) {
                (self.on_spent)(spent);
            }
            let reply = reply_text(&body).ok_or_else(|| answer.unreadable())?;
            if reply.is_empty() {
                return Err(ModelError::Blank);
            }
            on_delta(&reply);
            return Ok(reply);
        }

        stream.finish(on_delta)?;
        if let Some(body) = stream.usage.as_ref()
            && let Some(spent) = Spent::on(body, self.config.provider)
        {
            (self.on_spent)(spent);
        }
        if stream.reply.is_empty() {
            Err(ModelError::Blank)
        } else {
            Ok(stream.reply)
        }
    }

    /// Gemini was taught to point from 0 to 1000, and does so even when it is asked for pixels.
    fn scale(&self) -> Scale {
        if self.config.model.to_ascii_lowercase().contains("gemini") {
            Scale::Thousandths
        } else {
            Scale::Pixels
        }
    }
}

impl<T: Transport + Send> TextModel for ChatModel<T> {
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
        let user_content = match camera {
            Some(camera) => json!([
                { "type": "text", "text": prompt },
                { "type": "text", "text": "The next image is the latest still from the user's camera, shared for this Listen In room." },
                {
                    "type": "image_url",
                    "image_url": {
                        "url": camera_url(camera, self.config.vision_mode.frame_width())?,
                        "detail": self.config.vision_mode.detail()
                    }
                }
            ]),
            None => json!(prompt),
        };
        let request = json!({
            "model": self.config.model,
            "stream": true,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user_content },
            ],
        });
        let bytes = request.to_string();
        let mut stream = SseReply::default();
        let mut parse_error = None;
        let answer = self
            .transport
            .post_stream_until(
                &self.config.url,
                self.config.key(),
                JSON,
                bytes.as_bytes(),
                &mut |chunk| {
                    if parse_error.is_none()
                        && let Err(error) = stream.push(chunk, on_delta)
                    {
                        parse_error = Some(error);
                    }
                    parse_error.is_none() && !stream.done
                },
                &mut || stop.asked(),
            )
            .map_err(ModelError::Unreachable)?
            .ok_or(ModelError::Stopped)?;

        if let Some(error) = parse_error {
            return Err(error);
        }
        if stop.asked() {
            return Err(ModelError::Stopped);
        }
        if !(200..300).contains(&answer.status) {
            return match answer.json() {
                Err(error) => Err(error),
                Ok(_) => Err(answer.unreadable()),
            };
        }
        if !stream.saw_sse && !answer.body.is_empty() {
            let body = answer.json()?;
            if let Some(spent) = Spent::on(&body, self.config.provider) {
                (self.on_spent)(spent);
            }
            let reply = reply_text(&body).ok_or_else(|| answer.unreadable())?;
            if reply.trim().is_empty() {
                return Err(ModelError::Blank);
            }
            on_delta(&reply);
            return Ok(reply);
        }
        stream.finish(on_delta)?;
        if let Some(body) = stream.usage.as_ref()
            && let Some(spent) = Spent::on(body, self.config.provider)
        {
            (self.on_spent)(spent);
        }
        if stop.asked() {
            return Err(ModelError::Stopped);
        }
        if stream.reply.trim().is_empty() {
            Err(ModelError::Blank)
        } else {
            Ok(stream.reply)
        }
    }
}

/// A small SSE decoder. It buffers bytes until complete lines so UTF-8 code points may span
/// network reads without being corrupted. Only complete `data:` events reach the UI.
#[derive(Default)]
struct SseReply {
    pending: Vec<u8>,
    data: Vec<String>,
    reply: String,
    usage: Option<Value>,
    saw_sse: bool,
    event_name: String,
    done: bool,
}

impl SseReply {
    fn push(&mut self, chunk: &[u8], on_delta: &mut dyn FnMut(&str)) -> Result<(), ModelError> {
        if self.done {
            return Ok(());
        }
        self.pending.extend_from_slice(chunk);
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.pending.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = std::str::from_utf8(&line).map_err(|error| ModelError::Unreadable(error.to_string()))?;
            self.line(line, on_delta)?;
            if self.done {
                break;
            }
        }
        Ok(())
    }

    fn line(&mut self, line: &str, on_delta: &mut dyn FnMut(&str)) -> Result<(), ModelError> {
        if line.is_empty() {
            return self.event(on_delta);
        }
        if let Some(data) = line.strip_prefix("data:") {
            self.saw_sse = true;
            self.data.push(data.strip_prefix(' ').unwrap_or(data).to_owned());
        } else if let Some(name) = line.strip_prefix("event:") {
            self.event_name = name.trim().to_owned();
        }
        Ok(())
    }

    fn event(&mut self, on_delta: &mut dyn FnMut(&str)) -> Result<(), ModelError> {
        if self.data.is_empty() {
            if self.event_name == "error" {
                self.event_name.clear();
                return Err(ModelError::Refused {
                    status: 200,
                    message: "the server sent an empty error event".to_owned(),
                });
            }
            self.event_name.clear();
            return Ok(());
        }
        let data = self.data.join("\n");
        self.data.clear();
        if self.event_name == "error" {
            self.event_name.clear();
            let parsed: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
            let message = parsed
                .get("error")
                .and_then(|error| error.get("message").or(Some(error)))
                .and_then(Value::as_str)
                .or_else(|| parsed.get("message").and_then(Value::as_str))
                .unwrap_or(&data)
                .to_owned();
            return Err(ModelError::Refused { status: 200, message });
        }
        self.event_name.clear();
        if data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let body: Value = serde_json::from_str(&data).map_err(|error| ModelError::Unreadable(error.to_string()))?;
        if let Some(message) = body
            .get("error")
            .and_then(|error| error.get("message").or(Some(error)))
            .and_then(Value::as_str)
        {
            return Err(ModelError::Refused {
                status: 200,
                message: message.to_owned(),
            });
        }
        if let Some(text) = delta_text(&body) {
            if !text.is_empty() {
                self.reply.push_str(&text);
                on_delta(&text);
            }
        }
        if body.get("usage").is_some() {
            self.usage = Some(body);
        }
        Ok(())
    }

    fn finish(&mut self, on_delta: &mut dyn FnMut(&str)) -> Result<(), ModelError> {
        if self.done {
            return Ok(());
        }
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            let line = std::str::from_utf8(&pending).map_err(|error| ModelError::Unreadable(error.to_string()))?;
            self.line(line.trim_end_matches('\r'), on_delta)?;
        }
        self.event(on_delta)
    }
}

fn delta_text(body: &Value) -> Option<String> {
    let delta = body.get("choices")?.get(0)?.get("delta")?;
    match delta.get("content").unwrap_or(&Value::Null) {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            let text: String = parts.iter().filter_map(|part| part.get("text")?.as_str()).collect();
            Some(text)
        }
        _ => None,
    }
}

/// The picture as an image URL, which holds the picture itself.
pub(crate) fn picture_url(frame: &Frame) -> Result<String, ModelError> {
    Ok(format!("data:image/jpeg;base64,{}", picture(frame)?))
}

/// The JPEG URL of one explicitly shared camera still, capped at the model's screen-frame width.
pub(crate) fn camera_url(camera: &CameraFrame, max_width: u32) -> Result<String, ModelError> {
    Ok(format!("data:image/jpeg;base64,{}", camera_picture(camera, max_width)?))
}

/// The model-bounded camera JPEG as base64.
pub(crate) fn camera_picture(camera: &CameraFrame, max_width: u32) -> Result<String, ModelError> {
    let decoded = image::load_from_memory(&camera.jpeg).map_err(|error| ModelError::Unreadable(error.to_string()))?;
    if decoded.width() != u32::from(camera.width) || decoded.height() != u32::from(camera.height) {
        return Err(ModelError::Unreadable("Camera frame dimensions did not match its JPEG.".into()));
    }
    let image = if max_width > 0 && decoded.width() > max_width {
        decoded.resize(
            max_width,
            (u64::from(decoded.height()) * u64::from(max_width) / u64::from(decoded.width())).max(1) as u32,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };
    let mut jpeg = Vec::new();
    image
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, PICTURE_QUALITY))
        .map_err(|error| ModelError::Unreadable(error.to_string()))?;
    Ok(STANDARD.encode(jpeg))
}

/// The picture as a JPEG, written in base64.
pub(crate) fn picture(frame: &Frame) -> Result<String, ModelError> {
    let jpeg = frame
        .jpeg(PICTURE_QUALITY)
        .map_err(|error| ModelError::Unreadable(error.to_string()))?;
    Ok(STANDARD.encode(jpeg))
}

/// What a refusal means when it is the picture that was refused. Servers have no code for it, only
/// words of their own, so those are kept beside it.
pub(crate) fn sightless(error: ModelError) -> ModelError {
    let ModelError::Refused { message, .. } = &error else {
        return error;
    };
    let words = message.to_lowercase();
    let picture = ["image", "vision", "multimodal", "mmproj"].iter().any(|word| words.contains(word));
    let unable = ["support", "not a multimodal", "at most 0", "missing data", "mmproj"]
        .iter()
        .any(|word| words.contains(word));
    if picture && unable {
        ModelError::Sightless(message.clone())
    } else {
        error
    }
}

/// The text of the first choice: a plain string, or the text parts of a list joined. A model that
/// spent its whole answer on thinking leaves nothing there, which is an empty reply.
fn reply_text(body: &Value) -> Option<String> {
    let message = body.get("choices")?.get(0)?.get("message")?;
    match message.get("content").unwrap_or(&Value::Null) {
        Value::Null => Some(String::new()),
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            let texts: Vec<&str> = parts.iter().filter_map(|part| part.get("text")?.as_str()).collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}
