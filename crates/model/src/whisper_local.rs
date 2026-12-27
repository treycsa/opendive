//! Speech written down by a Whisper server running on this same computer, reached over HTTP.
//!
//! The loopback-only discipline follows the local-Whisper pattern of Freefall (MIT; see the
//! `NOTICE` file): the address must name a literal loopback IP — `127.0.0.1` or `::1` — never a
//! host name, not even `localhost`, because a name can be made to point elsewhere. The request
//! carries no key, goes through no proxy, and a redirect is a refusal, not a direction: the
//! sound is never sent anywhere but the address the person wrote, on this computer.
//!
//! Off unless [`WHISPER_LOCAL_URL`] names the server. Nothing here runs unless it is set, and
//! the app's other ways of writing speech down are untouched by it.

use opendive_core::{ModelError, Sound};
use serde_json::Value;
use url::Url;

use crate::address;
use crate::config::USUAL_SPEECH_MODEL;
use crate::speech::form;
use crate::transport::{HttpTransport, Transport};

/// The address of a Whisper server on this computer, such as `http://127.0.0.1:8178/v1` for a
/// whisper.cpp server. Setting it turns this way of writing speech down on; leaving it unset
/// keeps it off.
pub const WHISPER_LOCAL_URL: &str = "OPENDIVE_WHISPER_LOCAL_URL";

/// The model name the local server is asked for. The usual one when it is not set: most local
/// servers answer to it whatever model they run.
pub const WHISPER_LOCAL_MODEL: &str = "OPENDIVE_WHISPER_LOCAL_MODEL";

/// Where transcriptions are asked for at a Whisper server whose address ends this way already.
const TRANSCRIPTIONS: &str = "/audio/transcriptions";

/// A Whisper server on this computer, asked the way [`crate::SpeechModel`] asks a remote one,
/// but only ever at a literal loopback address and never with a key.
pub struct LocalWhisper<T = HttpTransport> {
    url: String,
    model: String,
    language: Option<String>,
    transport: T,
}

impl LocalWhisper<HttpTransport> {
    /// A local Whisper server at `address`, reached over the real network — which for this
    /// address never leaves this computer. `Err` is why the address may not be used, in words
    /// for a person.
    pub fn new(address: &str, model: Option<&str>, language: Option<&str>) -> Result<Self, ModelError> {
        Self::over(address, model, language, HttpTransport::for_loopback_speech())
    }

    /// The server the environment names, when it names one. Nothing when [`WHISPER_LOCAL_URL`]
    /// is unset or empty: this way of writing speech down is off then, and what the app does
    /// today is unchanged.
    pub fn from_env(var: impl Fn(&str) -> Option<String>, language: Option<&str>) -> Option<Result<Self, ModelError>> {
        let address = var(WHISPER_LOCAL_URL).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())?;
        let model = var(WHISPER_LOCAL_MODEL).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
        Some(Self::new(&address, model.as_deref(), language))
    }
}

impl<T: Transport> LocalWhisper<T> {
    /// A local Whisper server at `address`, asked through `transport`. Tests use this with a
    /// fake: no test speaks, and none needs a server.
    pub fn over(address: &str, model: Option<&str>, language: Option<&str>, transport: T) -> Result<Self, ModelError> {
        Ok(Self {
            url: transcriptions_url(address)?,
            model: model.map(str::to_owned).unwrap_or_else(|| USUAL_SPEECH_MODEL.to_owned()),
            language: language.map(str::to_owned),
            transport,
        })
    }

    /// The words said in `sound`. Empty when the server heard none.
    pub fn words(&self, sound: &Sound) -> Result<String, ModelError> {
        // Checked again at the moment of sending, not only when this was made: the sound goes
        // to the address that was checked, or nowhere.
        if !address::is_literal_loopback(&self.url) {
            return Err(ModelError::NotSetUp(format!(
                "The local Whisper address {0} is not a loopback address on this computer.",
                self.url
            )));
        }
        let content_type = format!("multipart/form-data; boundary={}", crate::speech::BOUNDARY);
        let answer = self
            .transport
            .post(&self.url, None, &content_type, &form(&self.model, &sound.wav(), self.language.as_deref()))
            .map_err(ModelError::Unreachable)?;
        // A redirect is refused, never followed: wherever it points is not the address that
        // was checked, and the sound is not sent after it.
        if (300..400).contains(&answer.status) {
            return Err(ModelError::Unreachable(format!(
                "The local Whisper server answered with a redirect (HTTP {}), which is refused.",
                answer.status
            )));
        }
        let body = answer.json()?;
        body.get("text")
            .and_then(Value::as_str)
            .map(|text| text.trim().to_owned())
            .ok_or_else(|| answer.unreadable())
    }
}

/// The address transcriptions are asked for at the Whisper server `written` names, with
/// `/audio/transcriptions` at its end. `Err` is why the address may not be used, in words for
/// a person: anything but a literal loopback IP is refused, and so is an address with a name
/// and password, a `?` or a `#` in it.
pub fn transcriptions_url(written: &str) -> Result<String, ModelError> {
    let written = written.trim();
    let refused = |reason: &str| ModelError::NotSetUp(format!("The local Whisper address {written:?} cannot be used: {reason}"));
    let url = Url::parse(written).map_err(|_| refused("enter the full address, such as http://127.0.0.1:8178/v1"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(refused("use http:// or https://"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refused("remove the name and password from the address; a local Whisper server is sent no key"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(refused("remove the ? or # from the address, and everything after it"));
    }
    if !address::is_literal_loopback(written) {
        return Err(refused("a local Whisper server must be named by a loopback address on this computer, such as 127.0.0.1 or ::1 — a host name is not accepted, not even localhost"));
    }
    let base = url.as_str().trim_end_matches('/');
    if base.ends_with(TRANSCRIPTIONS) {
        return Ok(base.to_owned());
    }
    Ok(format!("{base}{TRANSCRIPTIONS}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::FakeTransport;

    #[test]
    fn loopback_addresses_are_accepted() {
        assert_eq!(
            transcriptions_url("http://127.0.0.1:8178/v1").expect("ipv4 loopback"),
            "http://127.0.0.1:8178/v1/audio/transcriptions"
        );
        assert_eq!(
            transcriptions_url("http://[::1]:8178/v1").expect("ipv6 loopback"),
            "http://[::1]:8178/v1/audio/transcriptions"
        );
        assert_eq!(
            transcriptions_url("http://127.0.0.1:8178/v1/audio/transcriptions").expect("already the transcriptions address"),
            "http://127.0.0.1:8178/v1/audio/transcriptions"
        );
        assert_eq!(
            transcriptions_url(" http://127.0.0.1:8178/v1/ ").expect("space and a trailing slash"),
            "http://127.0.0.1:8178/v1/audio/transcriptions"
        );
    }

    #[test]
    fn non_loopback_addresses_are_refused() {
        for written in [
            "http://localhost:8178/v1",
            "http://192.168.1.10:8178/v1",
            "https://example.com/v1",
            "http://127.0.0.1@192.168.1.10:8178/v1",
            "http://user@127.0.0.1:8178/v1",
            "http://127.0.0.1:8178/v1?elsewhere=https://example.com",
            "ftp://127.0.0.1:8178/v1",
            "127.0.0.1:8178/v1",
            "",
        ] {
            assert!(transcriptions_url(written).is_err(), "{written} must be refused");
        }
    }

    #[test]
    fn the_setting_is_off_until_the_address_is_named() {
        assert!(LocalWhisper::from_env(|_| None, None).is_none());
        assert!(LocalWhisper::from_env(|_| Some("  ".to_owned()), None).is_none());
        let named = LocalWhisper::from_env(
            |name| (name == WHISPER_LOCAL_URL).then(|| "http://127.0.0.1:8178/v1".to_owned()),
            None,
        );
        assert!(matches!(named, Some(Ok(_))));
    }

    #[test]
    fn words_go_to_the_loopback_address_with_no_key() {
        let transport = FakeTransport::answering(200, r#"{"text": "  open the window  "}"#);
        let record = transport.clone();
        let whisper = LocalWhisper::over("http://127.0.0.1:8178/v1", None, None, transport).expect("loopback address");
        let sound = Sound::new(16_000, vec![0; 8_000]);
        assert_eq!(whisper.words(&sound).expect("the words"), "open the window");
        let posted = record.posted();
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0].url, "http://127.0.0.1:8178/v1/audio/transcriptions");
        assert_eq!(posted[0].key, None, "no key is ever sent to a local Whisper server");
    }

    #[test]
    fn a_redirect_is_refused_and_the_sound_is_not_sent_after_it() {
        let transport = FakeTransport::answering(302, "");
        let record = transport.clone();
        let whisper = LocalWhisper::over("http://127.0.0.1:8178/v1", None, None, transport).expect("loopback address");
        let sound = Sound::new(16_000, vec![0; 8_000]);
        let error = whisper.words(&sound).expect_err("a redirect is a refusal");
        assert!(error.to_string().contains("redirect"), "{error}");
        assert_eq!(record.posted().len(), 1, "the sound was sent once, to the checked address only");
    }

    #[test]
    fn a_server_that_is_not_there_is_unreachable_not_a_fallback() {
        let transport = FakeTransport::failing("nothing is running at http://127.0.0.1:8178.");
        let whisper = LocalWhisper::over("http://127.0.0.1:8178/v1", None, None, transport).expect("loopback address");
        let sound = Sound::new(16_000, vec![0; 8_000]);
        assert!(matches!(whisper.words(&sound), Err(ModelError::Unreachable(_))));
    }
}
