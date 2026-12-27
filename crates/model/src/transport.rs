//! The network: one request out, one answer back. Tests use [`crate::fakes::FakeTransport`].

use std::io::{ErrorKind, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::Duration;

use opendive_core::ModelError;
use serde_json::Value;
use ureq::http::Response;
use ureq::{Agent, Body, Error};
use url::Url;

use crate::address;

/// The longest one request may take. A model that reasons can take a while.
const TIMEOUT: Duration = Duration::from_secs(120);

/// The longest a server on this computer may take: it may have to load the model first, and may
/// have no graphics card to run it on.
const LOCAL_TIMEOUT: Duration = Duration::from_secs(300);

/// Speech recognition should fail fast enough to try local fallback before another long pause.
const SPEECH_TIMEOUT: Duration = Duration::from_secs(8);

/// The longest a question that no model has to think about may take.
const QUICK_TIMEOUT: Duration = Duration::from_secs(5);

/// The most of a server's answer quoted in an error.
const QUOTED: usize = 300;

/// What a JSON body is sent as.
pub const JSON: &str = "application/json";

/// What a server answered: its status, and the body as text whatever the status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub body: String,
}

impl Answer {
    /// The answer as JSON, when the server took the request.
    pub(crate) fn json(&self) -> Result<Value, ModelError> {
        if matches!(self.status, 502..=504) && self.body.trim().is_empty() {
            return Err(ModelError::Unreachable(format!(
                "HTTP {} returned no details. Check that the model service is running and reachable through the gateway.",
                self.status
            )));
        }
        let parsed: Option<Value> = serde_json::from_str(&self.body).ok();
        if !(200..300).contains(&self.status) {
            return Err(ModelError::Refused {
                status: self.status,
                message: parsed.as_ref().and_then(error_message).unwrap_or_else(|| self.quoted()),
            });
        }
        let parsed = parsed.ok_or_else(|| self.unreadable())?;
        // Some servers answer 200 with an error inside.
        if let Some(message) = error_message(&parsed) {
            return Err(ModelError::Refused {
                status: self.status,
                message,
            });
        }
        Ok(parsed)
    }

    /// The error for an answer that does not hold what was asked for.
    pub(crate) fn unreadable(&self) -> ModelError {
        ModelError::Unreadable(self.quoted())
    }

    /// The start of the body, to show in an error.
    pub(crate) fn quoted(&self) -> String {
        let body = self.body.trim();
        if body.is_empty() {
            return "the answer was empty".to_owned();
        }
        match body.char_indices().nth(QUOTED) {
            Some((end, _)) => format!("{}…", &body[..end]),
            None => body.to_owned(),
        }
    }
}

/// The message in `{"error": {"message": "…"}}` or `{"error": "…"}`.
fn error_message(body: &Value) -> Option<String> {
    let error = body.get("error")?;
    error.get("message").unwrap_or(error).as_str().map(str::to_owned)
}

pub trait Transport {
    /// Sends `body`, which is written the way `content_type` names. `Err` is why no answer came,
    /// in words for a person.
    fn post(&self, url: &str, key: Option<&str>, content_type: &str, body: &[u8]) -> Result<Answer, String>;

    /// Sends a request whose response body can be consumed in pieces. The default keeps custom
    /// transports source compatible and delivers their complete response as one piece.
    fn post_stream(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<Answer, String> {
        let answer = self.post(url, key, content_type, body)?;
        if (200..300).contains(&answer.status) {
            let _ = on_chunk(answer.body.as_bytes());
        }
        Ok(answer)
    }

    /// None means cancellation. Custom transports can poll on each chunk. HTTP also polls
    /// while waiting for headers or more bytes, always on the caller's thread.
    fn post_stream_until(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Answer>, String> {
        let mut stopped = false;
        let result = self.post_stream(url, key, content_type, body, &mut |chunk| {
            stopped |= should_stop();
            !stopped && on_chunk(chunk)
        });
        if stopped || should_stop() { Ok(None) } else { result.map(Some) }
    }

    /// Sends a newline-delimited JSON stream. Custom transports can use the same compatibility
    /// path as SSE transports; HTTP sets the media type expected by Ollama.
    fn post_stream_ndjson_until(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Answer>, String> {
        self.post_stream_until(url, key, content_type, body, on_chunk, should_stop)
    }

    /// Asks for what is at `url`, which should be there at once.
    fn get(&self, url: &str) -> Result<Answer, String>;
}

/// The real network.
#[derive(Debug, Clone)]
pub struct HttpTransport {
    agent: Agent,
    /// For servers on this computer: what goes to them must not pass through a proxy elsewhere.
    local: Agent,
}

impl Default for HttpTransport {
    fn default() -> Self {
        Self::with_timeouts(TIMEOUT, LOCAL_TIMEOUT)
    }
}

impl HttpTransport {
    /// Speech is optional on a custom server; use local Whisper when it is unavailable or slow.
    pub(crate) fn for_speech() -> Self {
        Self::with_timeouts(SPEECH_TIMEOUT, SPEECH_TIMEOUT)
    }

    /// Speech written down by a server on this computer, at an address already checked to be a
    /// literal loopback one: no proxy may carry the sound elsewhere, and no redirect is
    /// followed — a redirect comes back as the answer it is, and is refused by the caller.
    pub(crate) fn for_loopback_speech() -> Self {
        let agent: Agent = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(SPEECH_TIMEOUT))
            .proxy(None)
            .max_redirects(0)
            .build()
            .into();
        Self {
            agent: agent.clone(),
            local: agent,
        }
    }

    fn with_timeouts(remote: Duration, local: Duration) -> Self {
        // An error from the server has a message in its body, so it is read like any answer.
        let agent = || Agent::config_builder().http_status_as_error(false);
        Self {
            agent: agent().timeout_global(Some(remote)).build().into(),
            local: agent().timeout_global(Some(local)).proxy(None).build().into(),
        }
    }

    fn agent(&self, url: &str) -> &Agent {
        if address::is_local(url) { &self.local } else { &self.agent }
    }

    fn post_stream_with_accept(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        accept: &str,
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<Answer, String> {
        let mut request = self
            .agent(url)
            .post(url)
            .header("Content-Type", content_type)
            .header("Accept", accept);
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let response = request.send(body).map_err(|error| reason(&error, url))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let mut response = response;
            let body = response.body_mut().read_to_string().map_err(|error| error.to_string())?;
            return Ok(Answer { status, body });
        }
        let mut reader = response.into_body().into_reader();
        let mut chunk = [0; 8192];
        let mut captured = Vec::new();
        loop {
            let read = reader.read(&mut chunk).map_err(|error| reason_io(&error, url))?;
            if read == 0 {
                break;
            }
            captured.extend_from_slice(&chunk[..read]);
            if !on_chunk(&chunk[..read]) {
                break;
            }
        }
        Ok(Answer {
            status,
            body: String::from_utf8_lossy(&captured).into_owned(),
        })
    }

    fn post_stream_until_with_accept(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        accept: &str,
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Answer>, String> {
        if should_stop() {
            return Ok(None);
        }
        let permit = StreamPermit::acquire()?;
        let transport = self.clone();
        let (url, key, content_type, body, accept) = (
            url.to_owned(),
            key.map(str::to_owned),
            content_type.to_owned(),
            body.to_owned(),
            accept.to_owned(),
        );
        // Rendezvous in both directions. The worker cannot read another chunk until the caller
        // accepts the current one. Dropping the channels on cancellation discards late output.
        let (events, incoming) = sync_channel(0);
        let (resume, decision) = sync_channel(0);
        std::thread::Builder::new()
            .name("opendive-chat-http".into())
            .spawn(move || {
                let _permit = permit;
                let result = transport.post_stream_with_accept(&url, key.as_deref(), &content_type, &body, &accept, &mut |chunk| {
                    events.send(StreamEvent::Chunk(chunk.to_vec())).is_ok() && decision.recv().unwrap_or(false)
                });
                let _ = events.send(StreamEvent::Finished(result));
            })
            .map_err(|error| error.to_string())?;
        loop {
            let event = incoming.recv_timeout(STOP_POLL);
            if should_stop() {
                return Ok(None);
            }
            match event {
                Ok(StreamEvent::Chunk(chunk)) => {
                    let more = on_chunk(&chunk);
                    if should_stop() {
                        return Ok(None);
                    }
                    let _ = resume.send(more);
                }
                Ok(StreamEvent::Finished(result)) => return result.map(Some),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The model response worker exited unexpectedly.".into());
                }
            }
        }
    }
}

/// Why no answer came from `url`, in words for a person.
fn reason(error: &Error, url: &str) -> String {
    let server = Url::parse(url).map_or_else(|_| url.to_owned(), |url| url.origin().ascii_serialization());
    match error {
        Error::Io(cause) if cause.kind() == ErrorKind::ConnectionRefused => format!("nothing is running at {server}."),
        Error::ConnectionFailed => format!("nothing is running at {server}."),
        Error::Timeout(_) => format!("{server} took too long to answer."),
        error => error.to_string(),
    }
}

/// A cancelled blocking read can outlive the turn until network activity or the HTTP timeout.
/// Bound these workers across all clients, including clients recreated for the next voice goal.
static ACTIVE_STREAMS: AtomicUsize = AtomicUsize::new(0);
const MAX_STREAMS: usize = 4;
const STOP_POLL: Duration = Duration::from_millis(50);

struct StreamPermit;

impl StreamPermit {
    fn acquire() -> Result<Self, String> {
        let previous = ACTIVE_STREAMS.fetch_add(1, Ordering::Relaxed);
        let permit = Self;
        if previous >= MAX_STREAMS {
            return Err("Previous model requests are still closing. Please try again shortly.".to_owned());
        }
        Ok(permit)
    }
}

impl Drop for StreamPermit {
    fn drop(&mut self) {
        ACTIVE_STREAMS.fetch_sub(1, Ordering::Relaxed);
    }
}

enum StreamEvent {
    Chunk(Vec<u8>),
    Finished(Result<Answer, String>),
}

impl Transport for HttpTransport {
    fn post(&self, url: &str, key: Option<&str>, content_type: &str, body: &[u8]) -> Result<Answer, String> {
        let mut request = self.agent(url).post(url).header("Content-Type", content_type);
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        read(request.send(body), url)
    }

    fn post_stream(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<Answer, String> {
        self.post_stream_with_accept(url, key, content_type, body, "text/event-stream", on_chunk)
    }

    fn post_stream_until(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Answer>, String> {
        self.post_stream_until_with_accept(url, key, content_type, body, "text/event-stream", on_chunk, should_stop)
    }

    fn post_stream_ndjson_until(
        &self,
        url: &str,
        key: Option<&str>,
        content_type: &str,
        body: &[u8],
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Answer>, String> {
        self.post_stream_until_with_accept(url, key, content_type, body, "application/x-ndjson", on_chunk, should_stop)
    }

    fn get(&self, url: &str) -> Result<Answer, String> {
        let request = self.agent(url).get(url).config().timeout_global(Some(QUICK_TIMEOUT)).build();
        read(request.call(), url)
    }
}

fn read(response: Result<Response<Body>, Error>, url: &str) -> Result<Answer, String> {
    let mut response = response.map_err(|error| reason(&error, url))?;
    let status = response.status().as_u16();
    let body = response.body_mut().read_to_string().map_err(|error| reason(&error, url))?;
    Ok(Answer { status, body })
}

fn reason_io(error: &std::io::Error, url: &str) -> String {
    let server = Url::parse(url).map_or_else(|_| url.to_owned(), |url| url.origin().ascii_serialization());
    if error.kind() == ErrorKind::TimedOut {
        format!("{server} took too long to answer.")
    } else {
        error.to_string()
    }
}
