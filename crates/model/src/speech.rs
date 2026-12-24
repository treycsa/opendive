//! Speech written down: the sound goes to a speech endpoint as a file, and the words come back.
//!
//! The endpoint is the one beside the chat endpoint, `audio/transcriptions`, which OpenAI and
//! OpenRouter share and many other servers copy.

use opendive_core::{ModelError, Sound};
use serde_json::Value;

use crate::config::{Config, Provider, SPEECH_MODEL};
use crate::spent::{OnSpent, Spent};
use crate::transport::{Answer, HttpTransport, Transport};

/// The line between the parts of the form. It only has to be something the parts never hold,
/// and sound does not spell out this many letters by chance.
const BOUNDARY: &str = "opendive-part-7f3a9c41d2e84b06a5c1e97d";

pub struct SpeechModel<T = HttpTransport> {
    config: Config,
    model: String,
    language: Option<String>,
    transport: T,
    on_spent: OnSpent,
}

impl SpeechModel<HttpTransport> {
    /// A model reached over the real network.
    pub fn over_http(config: Config) -> Result<Self, ModelError> {
        Self::new(config, HttpTransport::default())
    }
}

impl<T: Transport> SpeechModel<T> {
    /// Fails when the setup names no model for speech, so that is said before anyone speaks.
    pub fn new(config: Config, transport: T) -> Result<Self, ModelError> {
        let model = config
            .speech_model
            .clone()
            .ok_or_else(|| ModelError::NotSetUp(format!("Set the speech model in {SPEECH_MODEL}.")))?;
        Ok(Self {
            config,
            model,
            language: None,
            transport,
            on_spent: Box::new(|_| {}),
        })
    }

    /// Uses one language tag in transcription requests. Nothing keeps the endpoint's current
    /// automatic language behavior.
    pub fn with_language(mut self, language: Option<&str>) -> Self {
        self.language = language.map(str::to_owned);
        self
    }

    /// Calls `on_spent` with what each answer cost.
    pub fn with_spent(mut self, on_spent: impl Fn(Spent) + Send + 'static) -> Self {
        self.on_spent = Box::new(on_spent);
        self
    }

    /// Asks a server of the person's own whether it has speech at all: many have only chat, and
    /// nobody should speak to one for nothing. The known providers are not asked.
    ///
    /// It is sent a moment of quiet, and has speech only if it writes that down. A form with no
    /// sound in it cannot tell: a server with speech refuses it, and so does one that reads every
    /// request as text, which then refuses the sound too.
    pub fn check(&self) -> Result<(), ModelError> {
        if self.config.provider != Provider::Other {
            return Ok(());
        }
        let answer = self.send(&form(&self.model, &quiet().wav(), None))?;
        if let 401 | 403 = answer.status {
            return answer.json().map(drop);
        }
        match answer.json() {
            Ok(body) if body.get("text").is_some_and(Value::is_string) => Ok(()),
            // Some servers answer 200 with an error inside where they have nothing.
            Err(ModelError::Refused { message, .. }) => Err(ModelError::NoVoice(message)),
            _ => Err(ModelError::NoVoice(answer.quoted())),
        }
    }

    /// The words said in `sound`. Empty when the model heard none.
    pub fn words(&self, sound: &Sound) -> Result<String, ModelError> {
        let answer = self.send(&form(&self.model, &sound.wav(), self.language.as_deref()))?;
        let body = answer.json()?;
        if let Some(spent) = Spent::on(&body, self.config.provider) {
            (self.on_spent)(spent);
        }
        body.get("text")
            .and_then(Value::as_str)
            .map(|text| text.trim().to_owned())
            .ok_or_else(|| answer.unreadable())
    }

    fn send(&self, form: &[u8]) -> Result<Answer, ModelError> {
        let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
        self.transport
            .post(&self.config.speech_url, self.config.key(), &content_type, form)
            .map_err(ModelError::Unreachable)
    }
}

/// The form a speech endpoint takes: the name of the model, and the sound as a file.
fn form(model: &str, wav: &[u8], language: Option<&str>) -> Vec<u8> {
    let mut form = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n"
    )
    .into_bytes();
    if let Some(language) = language {
        form.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{language}\r\n"
            )
            .as_bytes(),
        );
    }
    form.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    form.extend_from_slice(wav);
    form.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    form
}

/// Half a second of quiet: long enough for any server to take, and quick to write down.
fn quiet() -> Sound {
    Sound::new(16_000, vec![0; 8_000])
}
