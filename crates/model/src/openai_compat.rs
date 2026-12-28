//! A local server that speaks the OpenAI chat shape, named as its own provider.
//!
//! Some local inference servers — including the bare-metal appliance assessed in
//! `docs/integrations/llm-asm.md` — serve an OpenAI-compatible HTTP/SSE API of their own
//! (there, on port 8080) rather than Ollama's API. This module is the contract for such a
//! server, written against the generic shape alone: no code, text, or configuration from
//! any appliance's repository is used here, and nothing about a specific appliance is
//! assumed beyond the documented endpoint shape.
//!
//! It is a stub with a gate. The provider is **disabled by default**; while disabled it
//! makes no network calls at all, which the tests in `tests/openai_compat.rs` prove over a
//! recording transport. Enabled, it sends the same request the chat provider sends — the
//! instructions, the question, and the screen picture as an `image_url` — to
//! `{base}/chat/completions` and reads the reply from the first choice, so the existing
//! qwen4/Inferrax routing can be conformance-tested against the shape today.

use opendive_core::prompt::{instructions, question};
use opendive_core::{Ask, Model, ModelError, Scale};
use serde_json::{Value, json};

use crate::chat::{camera_url, picture, sightless};
use crate::settings::VisionMode;
use crate::transport::{HttpTransport, JSON, Transport};

/// `1`, `true` or `yes` turns the local compatible server on. Anything else, including
/// unset, leaves it off.
pub const ENABLED: &str = "OPENDIVE_LOCAL_COMPAT_ENABLED";
/// The address of the local compatible server, without a path.
pub const BASE_URL: &str = "OPENDIVE_LOCAL_COMPAT_BASE_URL";
/// The model the local server is asked for.
pub const MODEL: &str = "OPENDIVE_LOCAL_COMPAT_MODEL";
/// The key for the local server, if it wants one. Never printed.
pub const API_KEY: &str = "OPENDIVE_LOCAL_COMPAT_API_KEY";

/// Where such a server listens in the setup this stub was written for: the appliance
/// address from `docs/integrations/llm-asm.md`, on this computer.
const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8080";

/// The setup for the local OpenAI-compatible server. Off unless [`ENABLED`] says so.
#[derive(Clone, PartialEq, Eq)]
pub struct OpenAiCompatConfig {
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    key: Option<String>,
}

impl Default for OpenAiCompatConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: DEFAULT_BASE_URL.to_owned(),
            model: String::new(),
            key: None,
        }
    }
}

impl OpenAiCompatConfig {
    /// Reads the setup through `var`, which answers with a variable's value. Empty values
    /// count as not set. Without an explicit enabling value the provider stays off, whatever
    /// else is set.
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Self {
        let var = |name: &str| var(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
        let enabled = var(ENABLED).is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        Self {
            enabled,
            base_url: var(BASE_URL).unwrap_or_else(|| DEFAULT_BASE_URL.to_owned()),
            model: var(MODEL).unwrap_or_default(),
            key: var(API_KEY),
        }
    }

    /// Where chat requests are sent: the base address with the one path the shape defines.
    pub fn chat_completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
}

/// The key is never printed, in a log or an error.
impl std::fmt::Debug for OpenAiCompatConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatConfig")
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("key", &self.key.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

pub struct OpenAiCompatModel<T = HttpTransport> {
    config: OpenAiCompatConfig,
    transport: T,
    vision_mode: VisionMode,
}

impl OpenAiCompatModel<HttpTransport> {
    /// A model reached over the real network, when the setup enables it.
    pub fn over_http(config: OpenAiCompatConfig) -> Self {
        Self::new(config, HttpTransport::default())
    }
}

impl<T: Transport> OpenAiCompatModel<T> {
    pub fn new(config: OpenAiCompatConfig, transport: T) -> Self {
        Self {
            config,
            transport,
            vision_mode: VisionMode::Detailed,
        }
    }

    pub fn with_vision_mode(mut self, vision_mode: VisionMode) -> Self {
        self.vision_mode = vision_mode;
        self
    }

    pub fn config(&self) -> &OpenAiCompatConfig {
        &self.config
    }

    /// Whether this provider may be asked at all. When this is false, [`Model::next`]
    /// refuses before the transport is touched.
    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    fn body(&self, ask: &Ask<'_>) -> Result<Value, ModelError> {
        let mut content = vec![
            json!({ "type": "text", "text": question(ask.goal, ask.controls, ask.past) }),
            json!({ "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{}", picture(ask.picture)?), "detail": self.vision_mode.detail() } }),
        ];
        if let Some(camera) = ask.camera {
            content.push(
                json!({ "type": "text", "text": "The next image is a live camera still from the user, separate from the desktop screen." }),
            );
            content.push(json!({
                "type": "image_url",
                "image_url": {
                    "url": camera_url(camera, self.vision_mode.frame_width())?,
                    "detail": self.vision_mode.detail()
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

impl<T: Transport> Model for OpenAiCompatModel<T> {
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        if !self.config.enabled {
            return Err(ModelError::NotSetUp(format!(
                "The local OpenAI-compatible server is disabled. Set {ENABLED}=1 to use it."
            )));
        }
        if self.config.model.is_empty() {
            return Err(ModelError::NotSetUp(format!("Name the local server's model in {MODEL}.")));
        }
        let body = self.body(ask)?.to_string();
        let answer = self
            .transport
            .post(&self.config.chat_completions_url(), self.config.key(), JSON, body.as_bytes())
            .map_err(ModelError::Unreachable)?;
        let body = answer.json().map_err(sightless)?;
        reply_text(&body).ok_or_else(|| answer.unreadable())
    }

    fn frame_width(&self) -> u32 {
        self.vision_mode.frame_width()
    }

    /// Qwen models return places on a 0-to-1000 grid even when asked for pixels, as the
    /// Ollama provider already knows.
    fn scale(&self) -> Scale {
        if self.config.model.to_ascii_lowercase().contains("qwen") {
            Scale::Thousandths
        } else {
            Scale::Pixels
        }
    }
}

/// The text of the first choice: a plain string, or the text parts of a list joined.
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
