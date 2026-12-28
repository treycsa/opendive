//! What opendive does with a screen and a pointer.
//!
//! Nothing here calls the operating system or the network. The screen and the mouse are the
//! [`Screen`] and [`Input`] traits, and the model that decides what to do is the [`Model`] trait.
//! `opendive-platform` and `opendive-model` have the real ones; [`fakes`] has stand-ins for tests.

pub mod agent;
pub mod browser;
pub mod command;
pub mod controls;
pub mod desktop;
pub mod error;
pub mod executor;
pub mod fakes;
pub mod frame;
pub mod gate;
pub mod geometry;
pub mod launch;
pub mod log;
pub mod model;
pub mod phrases;
pub mod prompt;
pub mod roundtable;
pub mod session;
pub mod sound;

pub use agent::{Agent, Consent, Ending, Event, Said, Stop};
pub use browser::{
    BookmarkExpectation, BookmarkRecord, BrowserCommand, BrowserData, BrowserEntity, BrowserError, BrowserQuery, BrowserReply,
    BrowserRequest, BrowserSnapshot, BrowserTransport, FolderExpectation, FolderRecord, GroupExpectation, GroupRecord, GroupTarget,
    TabExpectation,
};
pub use command::{Button, Command, Key, ParseError, Place, Written};
pub use controls::{Control, Controls};
pub use desktop::{DesktopError, Input, Screen};
pub use error::Error;
pub use executor::{Executor, Mode, ModeChangeOrigin, ModeEscalationRefused, Step, authorize_mode_change};
pub use frame::Frame;
pub use gate::{Danger, Front, Risk, Target};
pub use geometry::{Bounds, Display, FrameMap, OutsideFrame, Point, Scale, Size, Spot};
pub use launch::{App, Folder, Launcher, OpenError, Thing, Window};
pub use model::{Ask, CameraFrame, Model, ModelError, TextModel, Turn};
pub use phrases::{NoiseFilter, PhrasePause, PhraseSettings, Phrases, SpeechThreshold};
pub use session::{FRAME_WIDTH, Session};
pub use sound::Sound;
