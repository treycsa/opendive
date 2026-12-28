//! The model: it is shown the screen and writes the next commands.
//!
//! This is only the question and the answer. `opendive-model` asks a real model over the
//! network; tests use [`crate::fakes::FakeModel`].

use std::sync::Arc;

use thiserror::Error;

use crate::Stop;
use crate::frame::Frame;
use crate::geometry::Scale;
use crate::sound::Sound;

/// One current, explicitly shared camera still. Its JPEG bytes are held in memory and are not
/// written to the roundtable transcript or other files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraFrame {
    pub width: u16,
    pub height: u16,
    pub jpeg: Arc<[u8]>,
}

/// What a model is asked each turn.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    /// What the person wants done, in their words.
    pub goal: &'a str,
    /// The screen as it is now. Commands point at places on it, on the model's [`Scale`].
    pub picture: &'a Frame,
    /// The latest camera still when the local user has enabled camera-to-model sharing.
    pub camera: Option<&'a CameraFrame>,
    /// The controls of the window in front, one a line, that commands can name by number. Empty
    /// when they could not be read.
    pub controls: &'a str,
    /// The turns before this one, oldest first.
    pub past: &'a [Turn],
}

/// One earlier turn: what the model wrote, and what came of each line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub reply: String,
    /// One sentence a line, in the order the lines were written.
    pub results: Vec<String>,
    /// What the person said while this turn was worked on, in their words, oldest first.
    pub said: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ModelError {
    #[error("No model is set up. {0}")]
    NotSetUp(String),
    #[error("The model could not be reached: {0}")]
    Unreachable(String),
    #[error("The model rejected the request ({status}): {message}")]
    Refused { status: u16, message: String },
    #[error("The model's answer could not be read: {0}")]
    Unreadable(String),
    /// Holds the server's own words.
    #[error("This model does not support images, so it cannot see your screen. Choose another. The server said: {0}")]
    Sightless(String),
    #[error("The model sent an empty reply. Try again, or choose another model.")]
    Blank,
    /// Holds the server's own words.
    #[error("This server does not support voice. Type your task instead. The server said: {0}")]
    NoVoice(String),
    /// Holds the start of what it wrote.
    #[error("The model did not answer with commands. Choose another model. It wrote: {0}")]
    NotCommands(String),
    #[error("ChatGPT could not answer through Codex: {0}")]
    Codex(String),
    #[error("The model was stopped before it answered.")]
    Stopped,
}

pub trait Model {
    /// The model's reply: commands, one per line.
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError>;

    /// The model's reply as it arrives. Implementations that cannot stream keep the same
    /// behavior and return the complete answer without provisional text events.
    fn next_stream(&mut self, ask: &Ask<'_>, on_delta: &mut dyn FnMut(&str)) -> Result<String, ModelError> {
        let _ = on_delta;
        self.next(ask)
    }

    /// Asks for a streamed answer until the person stops the run. Models that cannot cancel a request
    /// still honor the stop before using its reply once the request returns.
    fn next_stream_until(
        &mut self,
        ask: &Ask<'_>,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        if should_stop() {
            return Err(ModelError::Stopped);
        }
        let reply = self.next_stream(ask, on_delta)?;
        if should_stop() { Err(ModelError::Stopped) } else { Ok(reply) }
    }

    /// Asks with a bounded microphone phrase as well as the recognized text. Models that do not
    /// accept audio keep the existing text-only behavior. Implementations must check cancellation
    /// between audio chunks and before starting a response.
    fn next_audio_stream_until(
        &mut self,
        ask: &Ask<'_>,
        _audio: &Sound,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        self.next_stream_until(ask, on_delta, should_stop)
    }

    /// Some protocols only commit provisional text once a response completes successfully.
    fn needs_completed_reply(&self) -> bool {
        false
    }

    /// What the X and Y of its commands count.
    fn scale(&self) -> Scale {
        Scale::Pixels
    }

    /// Maximum width of screen pictures this model should receive.
    fn frame_width(&self) -> u32 {
        crate::session::FRAME_WIDTH
    }
}

/// A model asked for public conversation text without a picture, audio, or computer tools.
///
/// Listen In uses this separate interface so a model participant can only receive the room topic
/// and public transcript. `stop` is shared with the room lifecycle and cancels an in-flight answer.
pub trait TextModel: Send {
    fn answer_text(&mut self, system: &str, prompt: &str, stop: &Stop) -> Result<String, ModelError>;

    /// Answers a public room turn with the latest camera still when the user enabled room sharing.
    /// Text-only implementations fail closed rather than silently ignoring an explicitly shared image.
    fn answer_text_with_camera(
        &mut self,
        system: &str,
        prompt: &str,
        camera: Option<&CameraFrame>,
        stop: &Stop,
    ) -> Result<String, ModelError> {
        if camera.is_some() {
            return Err(ModelError::Unreadable(
                "This Listen In model cannot receive camera images.".to_owned(),
            ));
        }
        self.answer_text(system, prompt, stop)
    }

    /// Streams newly generated public reply text while answering a room turn.
    ///
    /// Existing implementations remain compatible: by default their completed answer is emitted
    /// once after success. A streaming implementation may emit text before a later cancellation or
    /// error, so callers must only persist the returned answer after this method succeeds.
    fn answer_text_stream_with_camera(
        &mut self,
        system: &str,
        prompt: &str,
        camera: Option<&CameraFrame>,
        stop: &Stop,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, ModelError> {
        let answer = self.answer_text_with_camera(system, prompt, camera, stop)?;
        if !answer.is_empty() {
            on_delta(&answer);
        }
        Ok(answer)
    }
}

/// Lets an agent be given whichever model was chosen while the app runs.
impl<M: Model + ?Sized> Model for Box<M> {
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        (**self).next(ask)
    }

    fn scale(&self) -> Scale {
        (**self).scale()
    }

    fn frame_width(&self) -> u32 {
        (**self).frame_width()
    }

    fn needs_completed_reply(&self) -> bool {
        (**self).needs_completed_reply()
    }

    fn next_stream(&mut self, ask: &Ask<'_>, on_delta: &mut dyn FnMut(&str)) -> Result<String, ModelError> {
        (**self).next_stream(ask, on_delta)
    }

    fn next_stream_until(
        &mut self,
        ask: &Ask<'_>,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        (**self).next_stream_until(ask, on_delta, should_stop)
    }

    fn next_audio_stream_until(
        &mut self,
        ask: &Ask<'_>,
        audio: &Sound,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        (**self).next_audio_stream_until(ask, audio, on_delta, should_stop)
    }
}

impl<M: TextModel + ?Sized> TextModel for Box<M> {
    fn answer_text(&mut self, system: &str, prompt: &str, stop: &Stop) -> Result<String, ModelError> {
        (**self).answer_text(system, prompt, stop)
    }

    fn answer_text_with_camera(
        &mut self,
        system: &str,
        prompt: &str,
        camera: Option<&CameraFrame>,
        stop: &Stop,
    ) -> Result<String, ModelError> {
        (**self).answer_text_with_camera(system, prompt, camera, stop)
    }

    fn answer_text_stream_with_camera(
        &mut self,
        system: &str,
        prompt: &str,
        camera: Option<&CameraFrame>,
        stop: &Stop,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, ModelError> {
        (**self).answer_text_stream_with_camera(system, prompt, camera, stop, on_delta)
    }
}
