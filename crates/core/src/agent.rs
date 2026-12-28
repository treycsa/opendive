//! A goal, worked on turn by turn: look at the screen, ask the model for the next commands,
//! carry them out, and look again.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::command::Command;
use crate::desktop::{Input, Screen};
use crate::error::Error;
use crate::executor::{Mode, Step};
use crate::frame::Frame;
use crate::gate::Danger;
use crate::geometry::{Point, Scale};
use crate::model::{Ask, Model, ModelError, Turn};
use crate::prompt::{MAX_LINES, command_lines};
use crate::session::Session;
use crate::sound::Sound;

/// The most turns one goal gets before the run gives up.
pub const MAX_TURNS: usize = 25;

/// How long the screen is left to change after a turn's commands, before it is looked at again.
pub const SETTLE: Duration = Duration::from_millis(700);

/// How many turns in a row may bring no command at all before the run ends. A model can slip once;
/// one that keeps at it does not know how to answer.
pub const MAX_LOST: usize = 3;

/// The most of a reply quoted when it was no command.
const QUOTED: usize = 120;

/// How often a run that waits for the person looks whether it can go on.
pub const GLANCE: Duration = Duration::from_millis(250);

/// How many glances in a row must find the pointer where it was before the person is taken to
/// have let go of the mouse: a second in all.
pub const AT_REST: usize = 4;

/// How many glances a run waits, after the person said yes, for their hand to come to rest and for the
/// window they were asked about to be in front again.
const COMES_BACK: usize = 8;

/// How far the pointer may be from where the run left it, in the display's units, and still be
/// taken as not moved. A mouse lying still can shiver by a unit or two.
const SHIVER: i32 = 3;

/// A way to stop a run from somewhere else, such as a button. A clone stops the same run.
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    /// The run ends before its next command.
    pub fn ask(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn asked(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Reset a completed run's stop before dispatching the next manual command or task.
    pub fn clear(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// What a person says to a run while it works, from somewhere else, such as the box they write
/// in. A clone speaks to the same run.
#[derive(Debug, Clone, Default)]
pub struct Said(Arc<Mutex<Option<Vec<String>>>>);

impl Said {
    /// Tells the run that is working. False when none is: the words went nowhere, and whoever
    /// said them should be told so.
    pub fn say(&self, words: &str) -> bool {
        match self.unread().as_mut() {
            Some(unread) => {
                unread.push(words.to_owned());
                true
            }
            None => false,
        }
    }

    /// What was said that the run has not read yet. Nothing at all while no run is working.
    fn unread(&self) -> MutexGuard<'_, Option<Vec<String>>> {
        // Whoever panicked while holding it left the words whole.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A run starts listening. Nothing said before it is meant for it.
    fn open(&self) {
        *self.unread() = Some(Vec::new());
    }

    /// What was said since the run last read.
    fn take(&self) -> Vec<String> {
        self.unread().as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Whether a person has added a direction the run has not read yet.
    fn has_words(&self) -> bool {
        self.unread().as_ref().is_some_and(|words| !words.is_empty())
    }

    /// The run means to end. If something was said that it has not read, that comes back and the
    /// run goes on listening. Otherwise the listening ends here, so nothing can be said to a run
    /// that will never read it.
    fn finish(&self) -> Vec<String> {
        let mut unread = self.unread();
        let last = unread.take().unwrap_or_default();
        if !last.is_empty() {
            *unread = Some(Vec::new());
        }
        last
    }

    /// The run has ended. What nobody read is dropped.
    fn close(&self) {
        *self.unread() = None;
    }
}

/// The person's yes to one risky step, from somewhere else, such as a button. A clone gives it to the
/// same run. Every question has a number of its own, so a yes is only ever to the question it was
/// given to: not to the next one, and not to the same one asked again.
#[derive(Debug, Clone, Default)]
pub struct Consent {
    asked: Arc<AtomicU64>,
    given: Arc<AtomicU64>,
}

impl Consent {
    pub fn give(&self, question: u64) {
        self.given.store(question, Ordering::SeqCst);
    }

    fn next(&self) -> u64 {
        self.asked.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn given(&self, question: u64) -> bool {
        self.given.load(Ordering::SeqCst) == question
    }
}

/// What a run tells whoever is watching it, as it happens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event<'a> {
    /// The screen is being looked at and the model asked. Turns count from 1.
    Asking { turn: usize },
    /// Stage durations for one request. Contains no user or model text.
    Timing {
        turn: usize,
        wait_ms: u128,
        capture_ms: u128,
        controls_ms: u128,
        model_ms: u128,
        mouse_moved: bool,
    },
    /// The provisional reply ended, successfully or after its stream was interrupted.
    Replied,
    /// The mouse or desktop changed while the model answered, so a fresh screen will be asked about.
    Retrying,
    /// The person added a direction, so the reply will be discarded and asked again.
    Redirected,
    /// A part of the model's answer as it arrives. A complete command may be handled before the
    /// rest of the answer, through the same approval and screen checks as a finished reply.
    TextDelta(&'a str),
    /// Where the next command will act, before it does.
    Aim(&'a Step),
    /// A command, carried out or in dry-run only shown.
    Step(&'a Step),
    /// A line that could not be carried out. The model is told, and tries again next turn.
    Problem { line: &'a str, error: &'a Error },
    /// The person has taken the mouse. Nothing is done until they have let go of it.
    Waiting,
    /// The next command is risky. It is left until the person says yes, with [`Consent::give`] and
    /// this number, or says anything else, which is a no.
    Approval { question: u64, danger: &'a Danger },
    /// What they said to it.
    Answered { yes: bool },
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum Ending {
    /// The model said the goal was reached, or could not be.
    Done { summary: String },
    /// Dry-run: the first turn's commands were shown and nothing was touched.
    Shown,
    /// Someone asked it to stop.
    Stopped,
    /// It used every turn it had without finishing.
    OutOfTurns,
}

pub struct Agent<M> {
    model: M,
    max_turns: usize,
    settle: Duration,
    pause: Box<dyn FnMut(Duration) + Send>,
    stop: Stop,
    said: Said,
    consent: Consent,
}

impl<M: Model> Agent<M> {
    pub fn new(model: M) -> Self {
        Self {
            model,
            max_turns: MAX_TURNS,
            settle: SETTLE,
            pause: Box::new(std::thread::sleep),
            stop: Stop::default(),
            said: Said::default(),
            consent: Consent::default(),
        }
    }

    pub fn with_max_turns(mut self, max_turns: usize) -> Self {
        self.max_turns = max_turns;
        self
    }

    /// Replaces how the time between turns is passed. Tests record it instead of sleeping.
    pub fn with_pause(mut self, pause: impl FnMut(Duration) + Send + 'static) -> Self {
        self.pause = Box::new(pause);
        self
    }

    /// Stops this agent's runs. Keep a clone where a person can reach it.
    pub fn with_stop(mut self, stop: Stop) -> Self {
        self.stop = stop;
        self
    }

    /// Hears what is said to this agent's runs while they work. Keep a clone where a person can
    /// reach it.
    pub fn with_said(mut self, said: Said) -> Self {
        self.said = said;
        self
    }

    /// Takes the person's yes to a risky step. Keep a clone where a person can reach it.
    pub fn with_consent(mut self, consent: Consent) -> Self {
        self.consent = consent;
        self
    }

    /// Works on a goal until the model says it is done, someone stops it, or the turns run out.
    /// In dry-run it stops after the first turn, because nothing on the screen will change.
    ///
    /// What is said to it meanwhile is shown to the model on the next turn. The commands the
    /// model had already written are left: they were written without knowing of it.
    ///
    /// When the person moves the mouse, the run waits until they have let go of it, and then
    /// looks at the screen again: they may have changed what is on it.
    ///
    /// When the model asks the person something, nothing is done until they have said something
    /// back. What they said is shown to the model as anything else they say is.
    ///
    /// A command that [`crate::gate`] finds risky is not carried out before the person said yes to it,
    /// whatever the model asked them or was told before.
    pub fn run<S: Screen, I: Input>(
        &mut self,
        session: &mut Session<S, I>,
        goal: &str,
        on: impl FnMut(Event<'_>),
    ) -> Result<Ending, Error> {
        // A stop asked for during the last run is not meant for this one.
        self.stop.clear();
        self.run_dispatched(session, goal, on)
    }

    /// For callers that already cleared the stop token before scheduling a worker.
    /// Preserve any cancellation received while that worker was starting.
    pub fn run_dispatched<S: Screen, I: Input>(
        &mut self,
        session: &mut Session<S, I>,
        goal: &str,
        on: impl FnMut(Event<'_>),
    ) -> Result<Ending, Error> {
        self.run_dispatched_with_audio(session, goal, None, on)
    }

    /// Starts a run from a finalized microphone phrase. Audio is offered to the first model turn
    /// only; later turns use the same text context and protocol as an ordinary run.
    pub fn run_dispatched_with_audio<S: Screen, I: Input>(
        &mut self,
        session: &mut Session<S, I>,
        goal: &str,
        audio: Option<&Sound>,
        on: impl FnMut(Event<'_>),
    ) -> Result<Ending, Error> {
        if self.stop.asked() {
            return Ok(Ending::Stopped);
        }
        self.said.open();
        session.set_scale(self.model.scale());
        let ending = self.work(session, goal, audio, on);
        // What a person writes by hand after the run is in pixels.
        session.set_scale(Scale::Pixels);
        self.said.close();
        ending
    }

    fn work<S: Screen, I: Input>(
        &mut self,
        session: &mut Session<S, I>,
        goal: &str,
        mut first_audio: Option<&Sound>,
        mut on: impl FnMut(Event<'_>),
    ) -> Result<Ending, Error> {
        let mut past: Vec<Turn> = Vec::new();
        // Where the run last put the pointer. Nowhere until it has, and again once the person
        // has moved it.
        let mut left: Option<Point> = None;
        // How many turns in a row brought no command.
        let mut lost = 0;
        for turn in 1..=self.max_turns {
            // The picture is taken once the person's hand is off the mouse.
            let wait_started = Instant::now();
            self.give_way(session, &mut left, &mut on)?;
            let person_wait_ms = wait_started.elapsed().as_millis();
            if self.stop.asked() {
                return Ok(Ending::Stopped);
            }
            on(Event::Asking { turn });
            let capture_started = Instant::now();
            let frame_width = self.model.frame_width();
            let picture = session.look(frame_width)?;
            let camera = session.camera_frame();
            let capture_ms = capture_started.elapsed().as_millis();
            let controls_started = Instant::now();
            let controls = session.list_controls();
            let controls_ms = controls_started.elapsed().as_millis();
            let ask = Ask {
                goal,
                picture: &picture,
                camera: camera.as_ref(),
                controls: &controls,
                past: &past,
            };
            // Taking the mouse cancels the reply so the person regains control. A changed screen
            // is checked after generation. Cancelling for animated pixels repeatedly reloads the
            // model and can leave a voice request waiting for tens of seconds.
            let cursor_at = session.pointer().ok();
            let mut mouse_moved = false;
            let stop = self.stop.clone();
            let mut streamed = String::new();
            let wait_for_completion = self.model.needs_completed_reply();
            let mut first_command = None;
            let command_ready = Cell::new(false);
            let mut redirected = false;
            // Only words said once this reply is under way interrupt it. Words that were already
            // waiting before the model was asked belong to the command loop below, which leaves
            // the command undone and carries them into the next turn.
            let saw_delta = Cell::new(false);
            // Check immediately before the request starts, then at most twice a second while it streams.
            let mut should_stop = || {
                if stop.asked() {
                    return true;
                }
                if let Some(before) = cursor_at
                    && let Ok(now) = session.pointer()
                {
                    mouse_moved |= now.x.abs_diff(before.x) > SHIVER as u32 || now.y.abs_diff(before.y) > SHIVER as u32;
                }
                redirected |= saw_delta.get() && self.said.has_words();
                mouse_moved || command_ready.get() || redirected
            };
            let model_started = Instant::now();
            let mut on_delta = |text: &str| {
                saw_delta.set(true);
                on(Event::TextDelta(text));
                if first_command.is_none() {
                    streamed.push_str(text);
                    // split_terminator also returns an unterminated tail. A syntactically
                    // valid prefix like "click 1 2" may still become "click 1 234".
                    if wait_for_completion || !text.contains('\n') {
                        return;
                    }
                    if let Some((complete, _)) = streamed.rsplit_once('\n')
                        && let Some(line) = command_lines(complete).next()
                        && line.parse::<Command>().is_ok()
                    {
                        first_command = Some(line.to_owned());
                        command_ready.set(true);
                    }
                }
            };
            let reply = if let Some(audio) = first_audio.take() {
                self.model.next_audio_stream_until(&ask, audio, &mut on_delta, &mut should_stop)
            } else {
                self.model.next_stream_until(&ask, &mut on_delta, &mut should_stop)
            };
            on(Event::Timing {
                turn,
                wait_ms: person_wait_ms,
                capture_ms,
                controls_ms,
                model_ms: model_started.elapsed().as_millis(),
                mouse_moved,
            });
            // A direction can arrive between the transport's last poll and its return, or while
            // it is reporting a transport error. Let it supersede that response too — but only
            // when the reply was actually under way; earlier words are the command loop's.
            redirected |= saw_delta.get() && self.said.has_words();
            // A model that is stopped while it is asked fails, but the run was only stopped.
            if self.stop.asked() {
                return Ok(Ending::Stopped);
            }
            if mouse_moved {
                on(Event::Retrying);
                if mouse_moved {
                    if left.is_none() {
                        left = cursor_at;
                    }
                    self.give_way(session, &mut left, &mut on)?;
                }
            }
            if redirected {
                let said = self.said.take();
                if !said.is_empty() {
                    on(Event::Redirected);
                    past.push(Turn {
                        reply: streamed,
                        results: vec!["(the reply was stopped when the person added a direction)".to_owned()],
                        said,
                    });
                    continue;
                }
            }
            if mouse_moved {
                continue;
            }
            // The first full command line is enough to start the existing gated action path.
            // Ignore the rest of the answer and ask again from a fresh picture after it runs.
            let reply = match (first_command, reply) {
                (Some(command), Ok(_) | Err(ModelError::Stopped)) => command,
                (_, result) => result?,
            };
            on(Event::Replied);

            match no_command(&reply) {
                None => lost = 0,
                Some(error) => {
                    lost += 1;
                    // Dry-run has only this turn to say it in.
                    if lost == MAX_LOST || session.mode() == Mode::DryRun {
                        return Err(error.into());
                    }
                }
            }

            let mut results = Vec::new();
            let mut said = Vec::new();
            let limit = if wait_for_completion { 1 } else { MAX_LINES };
            for line in command_lines(&reply).take(limit) {
                if self.stop.asked() {
                    return Ok(Ending::Stopped);
                }
                said = self.said.take();
                if !said.is_empty() {
                    results.push(format!("{line} (not carried out: the person said something new first)"));
                    break;
                }
                if self.give_way(session, &mut left, &mut on)? {
                    results.push(format!("{line} (not carried out: the person used the mouse first)"));
                    break;
                }
                // `done` or `ask` after other commands was written before their effect could be
                // seen. It is passed over: the model looks at the screen again and can say it then.
                if !results.is_empty() && is_for_the_person(line) {
                    break;
                }
                let approved_at = match self.allowed(session, line, &mut left, &mut on) {
                    Ok(Answer::Yes) => None,
                    Ok(Answer::Confirmed(at)) => Some(at),
                    // It was stopped instead, which is seen below.
                    Ok(Answer::Stopped) => break,
                    Ok(Answer::No(words)) => {
                        said = words;
                        results.push(format!("{line} (not carried out: the person was asked and did not allow it)"));
                        break;
                    }
                    Err(error @ Error::Desktop(_)) => return Err(error),
                    Err(error) => {
                        results.push(left_out(line, &error, &mut on));
                        break;
                    }
                };
                // A fast reply can beat the next sample. The person may also have used
                // the mouse to approve, so compare against its position after hand-back.
                if session.mode() == Mode::Drive && (results.is_empty() || approved_at.is_some()) {
                    let current = session.peek(frame_width)?;
                    let baseline = approved_at.or(cursor_at);
                    let moved = if let Some(at) = baseline {
                        let now = session.pointer()?;
                        now.x.abs_diff(at.x) > SHIVER as u32 || now.y.abs_diff(at.y) > SHIVER as u32
                    } else {
                        false
                    };
                    if moved || frame_changed(&picture, &current) {
                        on(Event::Retrying);
                        if moved {
                            left = baseline;
                        }
                        results.push(format!("{line} (skipped because the desktop changed)"));
                        break;
                    }
                }
                if self.stop.asked() {
                    return Ok(Ending::Stopped);
                }
                // Approval and mouse hand-back can take time. Recheck at the action boundary so
                // a direction received during either wait still wins over this stale command.
                said = self.said.take();
                if !said.is_empty() {
                    results.push(format!("{line} (not carried out: the person added a direction first)"));
                    break;
                }
                match carry_out(session, line, &mut left, &mut on) {
                    Ok(step) => {
                        if let Command::Done { summary } = step.command {
                            said = self.said.finish();
                            if said.is_empty() {
                                return Ok(Ending::Done { summary });
                            }
                            results.push(format!("{line} (but the person then said more)"));
                            break;
                        }
                        if let Command::Ask { .. } = step.command {
                            // In dry-run the question is only shown, like everything else.
                            if step.performed {
                                said = self.answer();
                            }
                            results.push(format!("{line} (asked)"));
                            // The lines after it were written without knowing the answer.
                            break;
                        }
                        if let Some(thing) = step.opens {
                            let did = if step.performed { "opened" } else { "would open" };
                            results.push(format!("{line} ({did} {thing})"));
                            // The lines after it were written without seeing what it opened.
                            break;
                        }
                        #[cfg(feature = "chrome-companion")]
                        if let Some(result) = step.result {
                            results.push(format!("{line} (browser result: {result})"));
                            // The next model turn must see the filtered browser result before it
                            // can safely plan another companion operation.
                            break;
                        }
                        // Next turn the numbers are of another list, so the control is named too.
                        let on = step.control.map(|control| format!(" on the {control}")).unwrap_or_default();
                        results.push(format!("{line} (carried out{on})"));
                    }
                    // The computer itself failed: another turn would fail the same way.
                    Err(error @ Error::Desktop(_)) => return Err(error),
                    Err(error) => {
                        results.push(left_out(line, &error, &mut on));
                        // The lines after it were written as if this one had worked.
                        break;
                    }
                }
            }
            if self.stop.asked() {
                return Ok(Ending::Stopped);
            }
            if session.mode() == Mode::DryRun {
                return Ok(Ending::Shown);
            }
            if results.is_empty() {
                on(Event::Problem {
                    line: "an empty reply",
                    error: &ModelError::Blank.into(),
                });
                results.push("(the reply had no command in it)".to_owned());
            }
            // And what was said while the last command was carried out.
            said.extend(self.said.take());
            past.push(Turn { reply, results, said });
            (self.pause)(self.settle);
        }
        Ok(Ending::OutOfTurns)
    }
}

/// What the person said to a risky step.
enum Answer {
    /// The step is plain and they were not asked.
    Yes,
    /// They approved, and gave the pointer back at this position.
    Confirmed(Point),
    /// Anything else, in their words.
    No(Vec<String>),
    Stopped,
}

impl<M> Agent<M> {
    /// Asks the person before a line that is risky, and waits for as long as they need.
    fn allowed<S: Screen, I: Input>(
        &mut self,
        session: &mut Session<S, I>,
        line: &str,
        left: &mut Option<Point>,
        on: &mut impl FnMut(Event<'_>),
    ) -> Result<Answer, Error> {
        let Some(danger) = session.weigh(line)? else {
            return Ok(Answer::Yes);
        };
        // The overlay shows what is meant while they decide.
        on(Event::Aim(&session.plan(line)?));
        let question = self.consent.next();
        on(Event::Approval { question, danger: &danger });
        loop {
            if self.stop.asked() {
                return Ok(Answer::Stopped);
            }
            // Words come first: whoever says more after a yes has changed their mind.
            let said = self.said.take();
            if !said.is_empty() {
                on(Event::Answered { yes: false });
                return Ok(Answer::No(said));
            }
            if self.consent.given(question) {
                break;
            }
            (self.pause)(GLANCE);
        }
        on(Event::Answered { yes: true });
        // They used the mouse to say so. That is not taking it from the run.
        *left = None;
        let mut at = session.pointer()?;
        for _ in 0..COMES_BACK {
            let back = session.give_back();
            (self.pause)(GLANCE);
            let now = session.pointer()?;
            let rests = now == at;
            at = now;
            // The yes was to this, and to nothing that came in its place.
            if back && rests && session.weigh(line)?.as_ref() == Some(&danger) {
                return Ok(if self.stop.asked() {
                    Answer::Stopped
                } else {
                    Answer::Confirmed(at)
                });
            }
        }
        Err(Error::Changed)
    }

    /// Waits until the person says something, for as long as they need. Nothing at all when the
    /// run is asked to stop first.
    fn answer(&mut self) -> Vec<String> {
        loop {
            let said = self.said.take();
            if !said.is_empty() || self.stop.asked() {
                return said;
            }
            (self.pause)(GLANCE);
        }
    }

    /// Waits while the person has the mouse: the pointer is not where the run left it. The wait
    /// ends once the pointer has lain still for a second, or the run is asked to stop. True when
    /// there was anything to wait for.
    fn give_way<S: Screen, I: Input>(
        &mut self,
        session: &mut Session<S, I>,
        left: &mut Option<Point>,
        on: &mut impl FnMut(Event<'_>),
    ) -> Result<bool, Error> {
        let Some(was) = *left else {
            return Ok(false);
        };
        let mut at = session.pointer()?;
        if (at.x - was.x).abs() <= SHIVER && (at.y - was.y).abs() <= SHIVER {
            return Ok(false);
        }
        // The pointer is the person's from here on, until the run next puts it somewhere.
        *left = None;
        on(Event::Waiting);
        let mut rests = 0;
        while rests < AT_REST && !self.stop.asked() {
            (self.pause)(GLANCE);
            let now = session.pointer()?;
            if now == at {
                rests += 1;
            } else {
                rests = 0;
                at = now;
            }
        }
        Ok(true)
    }
}

/// Whether enough sampled screen areas changed that a streamed answer should be discarded.
fn frame_changed(before: &Frame, after: &Frame) -> bool {
    if before.display() != after.display() || before.size() != after.size() {
        return true;
    }
    const ACROSS: u32 = 48;
    const DOWN: u32 = 27;
    const PIXEL_DELTA: i16 = 48;
    let size = before.size();
    if size.width == 0 || size.height == 0 {
        return false;
    }
    let before = before.rgba();
    let after = after.rgba();
    let mut changed = 0;
    for y in 0..DOWN {
        let py = (y * size.height / DOWN).min(size.height - 1) as usize;
        for x in 0..ACROSS {
            let px = (x * size.width / ACROSS).min(size.width - 1) as usize;
            let at = (py * size.width as usize + px) * 4;
            let different = (0..3).any(|channel| (i16::from(before[at + channel]) - i16::from(after[at + channel])).abs() >= PIXEL_DELTA);
            if different {
                changed += 1;
            }
        }
    }
    // A handful of cursor, caret, or animation pixels should not interrupt a reply. A broad
    // change such as a dialog, navigation, or window switch means the old picture is stale.
    changed >= (ACROSS * DOWN / 20) as usize
}

/// What is wrong with a reply that does not begin with a command, or nothing when it does.
fn no_command(reply: &str) -> Option<ModelError> {
    let Some(first) = command_lines(reply).next() else {
        return Some(ModelError::Blank);
    };
    first.parse::<Command>().err().map(|_| {
        let end = first.char_indices().nth(QUOTED);
        ModelError::NotCommands(end.map_or_else(|| first.to_owned(), |(end, _)| format!("{}…", &first[..end])))
    })
}

/// Whether the line only says something to the person, and does nothing to the screen.
fn is_for_the_person(line: &str) -> bool {
    matches!(line.parse(), Ok(Command::Ask { .. } | Command::Done { .. }))
}

/// Tells that a line could not be carried out, and words it for the model.
fn left_out(line: &str, error: &Error, on: &mut impl FnMut(Event<'_>)) -> String {
    on(Event::Problem { line, error });
    format!("{line} (not carried out: {error})")
}

/// Carries one line out, and keeps in `left` where it put the pointer.
fn carry_out<S: Screen, I: Input>(
    session: &mut Session<S, I>,
    line: &str,
    left: &mut Option<Point>,
    on: &mut impl FnMut(Event<'_>),
) -> Result<Step, Error> {
    let aim = session.plan(line)?;
    on(Event::Aim(&aim));
    let step = session.act(line)?;
    // Only a command with a place puts the pointer somewhere. After any other, a pointer that
    // is elsewhere was moved by the person. It is read at once, before anyone can move it.
    if step.performed && step.at.is_some() {
        *left = Some(session.pointer()?);
    }
    on(Event::Step(&step));
    Ok(step)
}
