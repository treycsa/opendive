//! Asks a real model what to do next, and another to write down what was said.
//!
//! Most servers have a chat endpoint that takes a picture, with a speech endpoint
//! beside it, the shape OpenAI and OpenRouter share and most local servers copy. Which server,
//! which models and which key come from [`Config`]. HTTP uses [`Transport`]. OpenAI's
//! Realtime models use a WebSocket for the duration of a goal.
//!
//! The other way to a model is a ChatGPT subscription, through the person's own Codex: [`codex`].
//! And models can run on this computer, through the person's own Ollama: [`ollama`].
//!
//! The one other thing asked over the network is whether a newer version of the app is out:
//! [`update`].

mod address;
mod chat;
pub mod codex;
mod config;
pub mod fakes;
pub mod ollama;
pub mod openai_compat;
mod realtime;
mod settings;
pub mod shortcut;
mod speech;
mod spent;
mod transport;
pub mod update;
mod whisper_local;

pub use chat::ChatModel;
pub use codex::CodexModel;
pub use config::{Config, Provider};
pub use ollama::OllamaModel;
pub use openai_compat::{OpenAiCompatConfig, OpenAiCompatModel};
pub use realtime::RealtimeModel;
pub use settings::{Settings, VisionMode};
pub use speech::SpeechModel;
pub use spent::{OnSpent, Spent};
pub use transport::{Answer, HttpTransport, Transport};
pub use whisper_local::LocalWhisper;
