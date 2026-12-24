//! Stand-ins for the screen, the pointer and the model. Tests use these: no test moves the real mouse,
//! captures the real screen or calls a real model.
//!
//! Each one keeps what it was asked to do. A clone shares that record, so a test keeps one
//! clone and gives the other away.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::command::{Button, Key};
use crate::controls::{Control, Controls};
use crate::desktop::{DesktopError, Input, Screen};
use crate::frame::Frame;
use crate::gate::{Front, Target};
use crate::geometry::{Display, Point, Scale, Size};
use crate::launch::{App, Launcher, Thing, Window};
use crate::model::{Ask, Model, ModelError, Turn};

/// One thing a [`FakeInput`] was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    Move(Point),
    Click(Button),
    Drag { from: Point, to: Point },
    Scroll { dx: i32, dy: i32 },
    Text(String),
    Keys(Vec<Key>),
}

/// A mouse and keyboard that only write down what they are asked.
#[derive(Debug, Clone, Default)]
pub struct FakeInput {
    sent: Arc<Mutex<Vec<Sent>>>,
    /// Where the pointer is: where it was last sent, or where [`FakeInput::nudge`] put it.
    pointer: Arc<Mutex<Point>>,
    broken: Arc<AtomicBool>,
}

impl FakeInput {
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything asked of it, in order.
    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().expect("the record of input").clone()
    }

    /// From now on every request fails, as when the system refuses input.
    pub fn break_it(&self) {
        self.broken.store(true, Ordering::SeqCst);
    }

    /// The person moves the mouse: the pointer is here now, and nothing was asked of the fake.
    pub fn nudge(&self, at: Point) {
        *self.pointer.lock().expect("the pointer") = at;
    }

    fn record(&self, sent: Sent) -> Result<(), DesktopError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(DesktopError::Input("the fake is broken".into()));
        }
        match sent {
            Sent::Move(at) | Sent::Drag { to: at, .. } => self.nudge(at),
            _ => {}
        }
        self.sent.lock().expect("the record of input").push(sent);
        Ok(())
    }
}

impl Input for FakeInput {
    fn move_to(&mut self, at: Point) -> Result<(), DesktopError> {
        self.record(Sent::Move(at))
    }

    fn pointer(&mut self) -> Result<Point, DesktopError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(DesktopError::Input("the fake is broken".into()));
        }
        Ok(*self.pointer.lock().expect("the pointer"))
    }

    fn click(&mut self, button: Button) -> Result<(), DesktopError> {
        self.record(Sent::Click(button))
    }

    fn drag(&mut self, from: Point, to: Point) -> Result<(), DesktopError> {
        self.record(Sent::Drag { from, to })
    }

    fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), DesktopError> {
        self.record(Sent::Scroll { dx, dy })
    }

    fn type_text(&mut self, text: &str) -> Result<(), DesktopError> {
        self.record(Sent::Text(text.to_owned()))
    }

    fn press(&mut self, keys: &[Key]) -> Result<(), DesktopError> {
        self.record(Sent::Keys(keys.to_vec()))
    }
}

/// A screen with the displays it is given, each a flat grey picture.
#[derive(Debug, Clone)]
pub struct FakeScreen {
    displays: Arc<Mutex<Vec<Display>>>,
    /// How many picture pixels one display unit is: 2 on a Retina-like display.
    density: u32,
    captures: Arc<AtomicUsize>,
    broken: Arc<AtomicBool>,
}

impl FakeScreen {
    /// One main display of this size at the desktop's corner.
    pub fn new(size: Size) -> Self {
        Self::with_displays(vec![Display {
            id: 1,
            origin: Point::new(0, 0),
            size,
            primary: true,
        }])
    }

    pub fn with_displays(displays: Vec<Display>) -> Self {
        Self {
            displays: Arc::new(Mutex::new(displays)),
            density: 1,
            captures: Arc::default(),
            broken: Arc::default(),
        }
    }

    /// Pictures come out `density` times larger than the display's own units.
    pub fn dense(mut self, density: u32) -> Self {
        self.density = density;
        self
    }

    /// How many pictures were taken.
    pub fn captures(&self) -> usize {
        self.captures.load(Ordering::SeqCst)
    }

    /// From now on capturing fails, as when the system refuses it.
    pub fn break_it(&self) {
        self.broken.store(true, Ordering::SeqCst);
    }

    /// Removes a display, as when it is unplugged.
    pub fn disconnect(&self, id: u32) {
        self.displays.lock().unwrap().retain(|display| display.id != id);
    }
}

impl Screen for FakeScreen {
    fn displays(&self) -> Result<Vec<Display>, DesktopError> {
        Ok(self.displays.lock().unwrap().clone())
    }

    fn capture(&self, display: &Display) -> Result<Frame, DesktopError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(DesktopError::Capture("the fake is broken".into()));
        }
        self.captures.fetch_add(1, Ordering::SeqCst);
        let size = Size::new(display.size.width * self.density, display.size.height * self.density);
        let grey = vec![128; 4 * size.width as usize * size.height as usize];
        Frame::new(*display, size, grey)
    }
}

/// A window with the controls it is given. A clone changes the same window.
#[derive(Debug, Clone, Default)]
pub struct FakeControls(Arc<Mutex<FakeWindow>>);

#[derive(Debug, Default)]
struct FakeWindow {
    controls: Vec<Control>,
    under: Option<Target>,
    focused: Option<Target>,
    front: Option<Front>,
    /// How often the keyboard was given back to it.
    given_back: usize,
}

impl FakeControls {
    pub fn new(controls: Vec<Control>) -> Self {
        let fake = Self::default();
        fake.become_now(controls);
        fake
    }

    /// From now on these are the controls of the window.
    pub fn become_now(&self, controls: Vec<Control>) {
        self.window().controls = controls;
    }

    /// From now on this is under every pixel.
    pub fn put_under(&self, role: &'static str, name: &str) {
        self.window().under = Some(target(role, name));
    }

    /// From now on this has the keyboard.
    pub fn focus(&self, role: &'static str, name: &str, secret: bool) {
        self.window().focused = Some(Target {
            secret,
            ..target(role, name)
        });
    }

    /// From now on this is the window in front.
    pub fn bring(&self, app: &str, title: &str) {
        let mut window = self.window();
        let id = window.front.as_ref().map_or(1, |front| front.id + 1);
        window.front = Some(Front {
            id,
            app: app.to_owned(),
            title: title.to_owned(),
        });
    }

    /// How often the keyboard was given back.
    pub fn given_back(&self) -> usize {
        self.window().given_back
    }

    fn window(&self) -> MutexGuard<'_, FakeWindow> {
        self.0.lock().expect("the window")
    }
}

fn target(role: &'static str, name: &str) -> Target {
    Target {
        role,
        name: name.to_owned(),
        secret: false,
    }
}

impl Controls for FakeControls {
    fn list(&mut self) -> Vec<Control> {
        self.window().controls.clone()
    }

    fn again(&mut self, number: u32) -> Option<Control> {
        self.list().into_iter().find(|control| control.number == number)
    }

    fn under(&mut self, _: Point) -> Option<Target> {
        self.window().under.clone()
    }

    fn focused(&mut self) -> Option<Target> {
        self.window().focused.clone()
    }

    fn front(&mut self) -> Option<Front> {
        self.window().front.clone()
    }

    fn give_back(&mut self) -> bool {
        self.window().given_back += 1;
        true
    }
}

/// A computer with the apps it is given, by name. It starts nothing: it keeps what was opened.
#[derive(Debug, Clone, Default)]
pub struct FakeLauncher {
    apps: Vec<App>,
    opened: Arc<Mutex<Vec<Thing>>>,
    /// How many more looks at the front find the old window, after something was opened.
    slow: Arc<AtomicUsize>,
    broken: Arc<AtomicBool>,
}

impl FakeLauncher {
    pub fn new<const N: usize>(names: [&str; N]) -> Self {
        let app = |name: &str| App {
            name: name.to_owned(),
            id: format!("id of {name}"),
            file: false,
        };
        Self {
            apps: names.into_iter().map(app).collect(),
            ..Self::default()
        }
    }

    /// What is opened takes this many looks to come to the front.
    pub fn slow(self, looks: usize) -> Self {
        self.slow.store(looks, Ordering::SeqCst);
        self
    }

    /// From now on nothing can be opened, as when the system refuses it.
    pub fn break_it(&self) {
        self.broken.store(true, Ordering::SeqCst);
    }

    /// Everything it opened, in order.
    pub fn opened(&self) -> Vec<Thing> {
        self.opened.lock().expect("the record of opened things").clone()
    }
}

impl Launcher for FakeLauncher {
    fn apps(&mut self) -> Vec<App> {
        self.apps.clone()
    }

    fn open(&mut self, thing: &Thing) -> Result<(), String> {
        if self.broken.load(Ordering::SeqCst) {
            return Err("the fake is broken".into());
        }
        self.opened.lock().expect("the record of opened things").push(thing.clone());
        Ok(())
    }

    fn front(&mut self) -> Option<Window> {
        let mut opened = self.opened().len();
        if opened > 0 && self.slow.load(Ordering::SeqCst) > 0 {
            self.slow.fetch_sub(1, Ordering::SeqCst);
            opened -= 1;
        }
        Some(Window {
            id: u32::try_from(opened).expect("a small number"),
            title: String::new(),
        })
    }
}

/// What a [`FakeModel`] was asked on one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub goal: String,
    /// The size of the picture it was shown.
    pub picture: Size,
    pub controls: String,
    pub past: Vec<Turn>,
}

/// A model that answers with the replies it was given, in order, and keeps what it was asked.
#[derive(Debug, Clone, Default)]
pub struct FakeModel {
    replies: Arc<Mutex<VecDeque<Result<String, ModelError>>>>,
    asked: Arc<Mutex<Vec<Asked>>>,
    scale: Scale,
}

impl FakeModel {
    /// Answers with these replies, one a turn. Asked for more, it fails.
    pub fn replying<const N: usize>(replies: [&str; N]) -> Self {
        let model = Self::default();
        for reply in replies {
            model.then(Ok(reply.to_owned()));
        }
        model
    }

    /// Points on this scale.
    pub fn on(mut self, scale: Scale) -> Self {
        self.scale = scale;
        self
    }

    /// Adds one more answer: a reply, or a failure such as the network being down.
    pub fn then(&self, answer: Result<String, ModelError>) {
        self.replies.lock().expect("the replies").push_back(answer);
    }

    /// Every turn it was asked, in order.
    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().expect("the record of asks").clone()
    }
}

impl Model for FakeModel {
    fn next(&mut self, ask: &Ask<'_>) -> Result<String, ModelError> {
        self.asked.lock().expect("the record of asks").push(Asked {
            goal: ask.goal.to_owned(),
            picture: ask.picture.size(),
            controls: ask.controls.to_owned(),
            past: ask.past.to_vec(),
        });
        self.replies
            .lock()
            .expect("the replies")
            .pop_front()
            .unwrap_or_else(|| Err(ModelError::Unreachable("the fake has no more replies".into())))
    }

    fn scale(&self) -> Scale {
        self.scale
    }
}
