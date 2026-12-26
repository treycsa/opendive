use std::sync::{Arc, Mutex};
use std::time::Duration;

use opendive_core::agent::{AT_REST, GLANCE, SETTLE};
use opendive_core::fakes::{FakeInput, FakeLauncher, FakeModel, FakeScreen, Sent};
use opendive_core::{
    Agent, Ask, Button, Command, DesktopError, Ending, Error, Event, Executor, Mode, Model, ModelError, Point, Said, Scale, Session, Size,
    Sound, Stop, Thing,
};
#[cfg(feature = "chrome-companion")]
use opendive_core::{BrowserData, BrowserError, BrowserReply, BrowserRequest, BrowserSnapshot, BrowserTransport, TabExpectation};

/// A screen the size of the picture a model is shown, so a pixel of one is a pixel of the other.
fn screen() -> FakeScreen {
    FakeScreen::new(Size::new(1280, 720))
}

fn session(screen: &FakeScreen, input: &FakeInput, mode: Mode) -> Session<FakeScreen, FakeInput> {
    let mut session = Session::new(screen.clone(), Executor::new(input.clone()).with_pause(|_| {}));
    session.set_mode(mode);
    session
}

#[cfg(feature = "chrome-companion")]
#[derive(Clone)]
struct InspectionTransport;

#[cfg(feature = "chrome-companion")]
impl BrowserTransport for InspectionTransport {
    fn send(&mut self, request: BrowserRequest) -> Result<BrowserReply, String> {
        Ok(BrowserReply {
            version: 1,
            request_id: request.request_id,
            ok: true,
            data: Some(BrowserData::Inspection {
                snapshot: BrowserSnapshot {
                    window_id: Some(8),
                    tabs: vec![TabExpectation {
                        id: "10".into(),
                        title: "Docs".into(),
                        url: "https://example.test/docs".into(),
                        window_id: 8,
                        pinned: false,
                        group_id: -1,
                    }],
                    groups: vec![],
                    bookmarks: vec![],
                    folders: vec![],
                    truncated: false,
                },
            }),
            error: None,
        })
    }
}

#[cfg(feature = "chrome-companion")]
#[test]
fn browser_inspection_result_is_in_the_next_model_turn_history() {
    let (screen, input) = (screen(), FakeInput::new());
    let executor = Executor::new(input).with_pause(|_| {}).with_browser_transport(InspectionTransport);
    let mut session = Session::new(screen, executor);
    session.set_mode(Mode::Drive);
    let model = FakeModel::replying([r#"chrome {"op":"inspect","query":{"tabs":"docs"}}"#, "done \"Found the docs tab.\""]);
    let mut agent = Agent::new(model.clone()).with_pause(|_| {});

    let ending = agent.run(&mut session, "find the docs tab", |_| {});

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Found the docs tab.".into()
        })
    );
    let asked = model.asked();
    assert_eq!(asked.len(), 2);
    let result = &asked[1].past[0].results[0];
    assert!(result.contains("browser result"));
    assert!(result.contains("\"title\":\"Docs\""));
}

#[cfg(feature = "chrome-companion")]
#[derive(Clone)]
struct FailedInspectionTransport;

#[cfg(feature = "chrome-companion")]
impl BrowserTransport for FailedInspectionTransport {
    fn send(&mut self, request: BrowserRequest) -> Result<BrowserReply, String> {
        Ok(BrowserReply {
            version: 1,
            request_id: request.request_id,
            ok: false,
            data: None,
            error: Some(BrowserError::new("companion_offline", "Chrome is not available.")),
        })
    }
}

#[cfg(feature = "chrome-companion")]
#[test]
fn browser_failure_is_a_model_visible_result_not_an_agent_error() {
    let (screen, input) = (screen(), FakeInput::new());
    let executor = Executor::new(input)
        .with_pause(|_| {})
        .with_browser_transport(FailedInspectionTransport);
    let mut session = Session::new(screen, executor);
    session.set_mode(Mode::Drive);
    let model = FakeModel::replying([
        r#"chrome {"op":"inspect","query":{"tabs":"docs"}}"#,
        "done \"Chrome was unavailable.\"",
    ]);
    let mut agent = Agent::new(model.clone()).with_pause(|_| {});

    let ending = agent.run(&mut session, "find the docs tab", |_| {});

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Chrome was unavailable.".into()
        })
    );
    assert!(model.asked()[1].past[0].results[0].contains("companion_offline"));
}

/// An agent that does not really wait between turns.
fn agent(model: &FakeModel) -> Agent<FakeModel> {
    Agent::new(model.clone()).with_pause(|_| {})
}

/// Runs a goal and keeps each event as one line: "asking 1", "aim click 5 5", "step click 5 5", "problem …".
fn run(agent: &mut Agent<FakeModel>, session: &mut Session<FakeScreen, FakeInput>) -> (Result<Ending, Error>, Vec<String>) {
    let mut events = Vec::new();
    let ending = agent.run(session, "open the settings", |event| keep(&mut events, event));
    (ending, events)
}

/// Every event but that the model answered, which is said of every turn and has a test of its own.
fn keep(events: &mut Vec<String>, event: Event<'_>) {
    if !matches!(event, Event::Replied | Event::Timing { .. }) {
        events.push(told(event));
    }
}

fn told(event: Event<'_>) -> String {
    match event {
        Event::Asking { turn } => format!("asking {turn}"),
        Event::Timing { .. } => "timing".to_owned(),
        Event::Aim(step) => format!("aim {}", step.line),
        Event::Step(step) => format!("step {}{}", step.line, if step.performed { "" } else { " (shown)" }),
        Event::Problem { line, error } => format!("problem {line}: {error}"),
        Event::Replied => "replied".to_owned(),
        Event::Retrying => "retrying".to_owned(),
        Event::Redirected => "redirected".to_owned(),
        Event::TextDelta(text) => format!("text {text}"),
        Event::Waiting => "waiting".to_owned(),
        Event::Approval { danger, .. } => format!("approval {}", danger.question),
        Event::Answered { yes } => format!("answered {}", if yes { "yes" } else { "no" }),
    }
}

#[derive(Clone)]
struct AudioModel(Arc<Mutex<Option<Vec<i16>>>>);

impl Model for AudioModel {
    fn next(&mut self, _ask: &Ask<'_>) -> Result<String, ModelError> {
        Ok("done \"Audio received.\"".to_owned())
    }

    fn next_audio_stream_until(
        &mut self,
        ask: &Ask<'_>,
        audio: &Sound,
        on_delta: &mut dyn FnMut(&str),
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<String, ModelError> {
        *self.0.lock().unwrap() = Some(audio.samples().to_vec());
        self.next_stream_until(ask, on_delta, should_stop)
    }
}

#[test]
fn a_finalized_voice_phrase_reaches_the_first_model_turn_as_audio() {
    let (screen, input) = (screen(), FakeInput::new());
    let audio = Sound::new(16_000, vec![17, -21, 30]);
    let received = Arc::new(Mutex::new(None));
    let model = AudioModel(received.clone());
    let mut agent = Agent::new(model).with_pause(|_| {});

    let ending = agent.run_dispatched_with_audio(&mut session(&screen, &input, Mode::Drive), "check this", Some(&audio), |_| {});

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Audio received.".into()
        })
    );
    assert_eq!(*received.lock().unwrap(), Some(vec![17, -21, 30]));
}

#[test]
fn in_dry_run_the_first_turn_is_shown_and_nothing_is_touched() {
    let (screen, input) = (screen(), FakeInput::new());
    let model = FakeModel::replying(["click 100 200\ntype \"hello\""]);

    let (ending, events) = run(&mut agent(&model), &mut session(&screen, &input, Mode::DryRun));

    assert_eq!(ending, Ok(Ending::Shown));
    assert_eq!(
        events,
        [
            "asking 1",
            "aim click 100 200",
            "step click 100 200 (shown)",
            "aim type \"hello\"",
            "step type \"hello\" (shown)"
        ]
    );
    assert_eq!(input.sent(), []);
    // The look before the ask. Screen checks happen after the reply arrives.
    assert_eq!(screen.captures(), 1);
    assert_eq!(model.asked().len(), 1);
}

#[test]
fn in_drive_each_turn_is_carried_out_and_the_screen_is_looked_at_again() {
    let (screen, input) = (screen(), FakeInput::new());
    let model = FakeModel::replying(["click 100 200", "type \"hello\"", "done \"Typed hello.\""]);

    let (ending, events) = run(&mut agent(&model), &mut session(&screen, &input, Mode::Drive));

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Typed hello.".into()
        })
    );
    assert_eq!(
        input.sent(),
        [
            Sent::Move(Point::new(100, 200)),
            Sent::Click(Button::Left),
            Sent::Text("hello".into())
        ]
    );
    // Each turn: look before asking and check before carrying out a command.
    assert_eq!(screen.captures(), 6);
    assert_eq!(events.iter().filter(|event| event.starts_with("asking")).count(), 3);
    assert_eq!(events.last().unwrap(), "step done \"Typed hello.\"");
}

#[test]
fn a_chrome_pin_is_not_reported_done_from_the_same_reply_that_clicked_pin() {
    let (screen, input) = (screen(), FakeInput::new());
    let model = FakeModel::replying([
        "click 100 200\ndone \"Pinned the requested tab.\"",
        "done \"Pinned the requested tab.\"",
    ]);
    let goal = "pin the open Chrome tab at https://example.test";
    let mut agent = agent(&model);
    let mut session = session(&screen, &input, Mode::Drive);
    let mut events = Vec::new();

    let ending = agent.run(&mut session, goal, |event| keep(&mut events, event));

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Pinned the requested tab.".into()
        })
    );
    assert_eq!(model.asked().len(), 2, "the result must be seen on a later turn");
    assert_eq!(model.asked()[0].goal, goal);
    assert_eq!(model.asked()[1].past[0].results, ["click 100 200 (carried out)"]);
}

#[test]
fn the_model_is_given_the_goal_the_picture_and_what_came_of_earlier_turns() {
    let model = FakeModel::replying(["click 100 200\nwait 50", "done \"Finished.\""]);

    run(&mut agent(&model), &mut session(&screen(), &FakeInput::new(), Mode::Drive))
        .0
        .unwrap();

    let asked = model.asked();
    assert_eq!(asked[0].goal, "open the settings");
    assert_eq!(asked[0].picture, Size::new(1280, 720));
    assert_eq!(asked[0].past, []);
    assert_eq!(asked[1].past.len(), 1);
    assert_eq!(asked[1].past[0].reply, "click 100 200\nwait 50");
    assert_eq!(asked[1].past[0].results, ["click 100 200 (carried out)", "wait 50 (carried out)"]);
}

#[test]
fn a_line_that_is_not_a_command_is_told_back_and_the_lines_after_it_are_left() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["press enter\nclick 5 5", "done \"Gave up.\""]);

    let (ending, events) = run(&mut agent(&model), &mut session(&screen(), &input, Mode::Drive));

    assert!(matches!(ending, Ok(Ending::Done { .. })));
    assert_eq!(input.sent(), []);
    assert!(
        events[1].starts_with("problem press enter: \"press\" is not a command."),
        "{events:?}"
    );
    let results = &model.asked()[1].past[0].results;
    assert_eq!(results.len(), 1);
    assert!(
        results[0].starts_with("press enter (not carried out: \"press\" is not a command."),
        "{results:?}"
    );
}

#[test]
fn a_place_outside_the_picture_is_told_back() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["click 5000 10", "done \"Stopped.\""]);

    run(&mut agent(&model), &mut session(&screen(), &input, Mode::Drive)).0.unwrap();

    assert_eq!(input.sent(), []);
    assert_eq!(
        model.asked()[1].past[0].results,
        ["click 5000 10 (not carried out: (5000, 10) is outside the 1280×720 picture of the screen.)"]
    );
}

#[test]
fn blank_lines_and_code_fences_in_a_reply_are_passed_over() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["```\n\n  click 7 8  \n```", "done \"Clicked.\""]);

    run(&mut agent(&model), &mut session(&screen(), &input, Mode::Drive)).0.unwrap();

    assert_eq!(input.sent(), [Sent::Move(Point::new(7, 8)), Sent::Click(Button::Left)]);
}

#[test]
fn a_reply_with_no_command_is_told_back() {
    let model = FakeModel::replying(["", "done \"Nothing to do.\""]);

    run(&mut agent(&model), &mut session(&screen(), &FakeInput::new(), Mode::Drive))
        .0
        .unwrap();

    assert_eq!(model.asked()[1].past[0].results, ["(the reply had no command in it)"]);
}

#[test]
fn no_more_than_five_lines_of_a_reply_are_carried_out() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["wait 1\nwait 2\nwait 3\nwait 4\nwait 5\nclick 9 9", "done \"Waited.\""]);

    run(&mut agent(&model), &mut session(&screen(), &input, Mode::Drive)).0.unwrap();

    assert_eq!(input.sent(), []);
    assert_eq!(model.asked()[1].past[0].results.len(), 5);
}

#[test]
fn done_written_before_the_result_could_be_seen_is_passed_over() {
    let (screen, input) = (screen(), FakeInput::new());
    let model = FakeModel::replying(["click 4 4\ndone \"Clicked it.\"", "done \"The page is open.\""]);

    let (ending, _) = run(&mut agent(&model), &mut session(&screen, &input, Mode::Drive));

    // The first done is not believed: the screen is looked at again and the model asked again.
    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "The page is open.".into()
        })
    );
    assert_eq!(screen.captures(), 4);
    assert_eq!(model.asked()[1].past[0].results, ["click 4 4 (carried out)"]);
}

#[test]
fn nothing_after_done_is_carried_out() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["done \"Already open.\"\nclick 9 9"]);

    let (ending, _) = run(&mut agent(&model), &mut session(&screen(), &input, Mode::Drive));

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Already open.".into()
        })
    );
    assert_eq!(input.sent(), []);
}

#[test]
fn a_stop_asked_for_during_a_turn_leaves_the_rest_undone() {
    let input = FakeInput::new();
    let stop = Stop::default();
    let model = FakeModel::replying(["click 1 1\nclick 2 2\nclick 3 3"]);
    let mut agent = agent(&model).with_stop(stop.clone());
    let mut session = session(&screen(), &input, Mode::Drive);

    // Someone presses Stop as the first click lands.
    let ending = agent.run(&mut session, "click three times", |event| {
        if matches!(event, Event::Step(_)) {
            stop.ask();
        }
    });

    assert_eq!(ending, Ok(Ending::Stopped));
    assert_eq!(input.sent(), [Sent::Move(Point::new(1, 1)), Sent::Click(Button::Left)]);
    assert_eq!(model.asked().len(), 1);
}

#[test]
fn a_model_stopped_while_it_is_asked_ends_the_run_as_stopped() {
    let stop = Stop::default();
    let model = FakeModel::default();
    model.then(Err(ModelError::Stopped));
    let mut agent = agent(&model).with_stop(stop.clone());

    // Someone presses Stop while the model is answering.
    let ending = agent.run(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "click three times", |_| {
        stop.ask()
    });

    assert_eq!(ending, Ok(Ending::Stopped));
}

#[test]
fn cancellation_during_dispatch_survives_worker_startup() {
    let stop = Stop::default();
    let model = FakeModel::replying(["click 20 20"]);
    let mut agent = agent(&model).with_stop(stop.clone());
    stop.ask();
    let result = agent.run_dispatched(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "go", |_| {
        panic!("cancelled task started")
    });
    assert_eq!(result, Ok(Ending::Stopped));
}

#[test]
fn a_stop_from_the_last_run_does_not_stop_the_next_one() {
    let stop = Stop::default();
    let model = FakeModel::replying(["done \"Second run.\""]);
    let mut agent = agent(&model).with_stop(stop.clone());
    stop.ask();

    let ending = agent.run(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "try again", |_| {});

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Second run.".into()
        })
    );
}

#[test]
fn what_is_said_during_a_turn_leaves_the_rest_undone_and_is_shown_on_the_next() {
    let input = FakeInput::new();
    let said = Said::default();
    let model = FakeModel::replying(["click 1 1\nclick 2 2", "done \"Used the menu.\""]);
    let mut agent = agent(&model).with_said(said.clone());
    let mut session = session(&screen(), &input, Mode::Drive);

    // The person speaks as the first click lands.
    let ending = agent.run(&mut session, "open the settings", |event| {
        if matches!(event, Event::Step(step) if step.line == "click 1 1") {
            assert!(said.say("use the menu instead"));
        }
    });

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Used the menu.".into()
        })
    );
    assert_eq!(input.sent(), [Sent::Move(Point::new(1, 1)), Sent::Click(Button::Left)]);
    let turn = &model.asked()[1].past[0];
    assert_eq!(
        turn.results,
        [
            "click 1 1 (carried out)",
            "click 2 2 (not carried out: the person said something new first)"
        ]
    );
    assert_eq!(turn.said, ["use the menu instead"]);
}

#[test]
fn what_is_said_while_the_model_is_asked_is_heard_before_its_reply_is_carried_out() {
    let input = FakeInput::new();
    let said = Said::default();
    let model = FakeModel::replying(["done \"Left it alone.\"", "done \"Left it alone.\""]);
    let mut agent = agent(&model).with_said(said.clone());
    let mut session = session(&screen(), &input, Mode::Drive);

    let ending = agent
        .run(&mut session, "open the settings", |event| {
            if matches!(event, Event::Asking { turn: 1 }) {
                said.say("no, leave it");
            }
        })
        .unwrap();

    // The words waited before the request began, so that reply was not carried out; the words are
    // carried into the next ask, which gets a fresh reply.
    assert_eq!(
        ending,
        Ending::Done {
            summary: "Left it alone.".into()
        }
    );
    assert_eq!(input.sent(), []);
    assert_eq!(model.asked().len(), 2);
    assert_eq!(model.asked()[1].past[0].said, ["no, leave it"]);
    assert_eq!(
        model.asked()[1].past[0].results,
        ["done \"Left it alone.\" (not carried out: the person said something new first)"]
    );
}

#[test]
fn what_is_said_as_the_model_says_done_keeps_the_run_going() {
    let said = Said::default();
    let model = FakeModel::replying(["done \"Opened.\"", "done \"Closed again.\""]);
    let mut agent = agent(&model).with_said(said.clone());
    let mut session = session(&screen(), &FakeInput::new(), Mode::Drive);
    let mut spoken = false;

    // The person speaks in the moment the run is ending.
    let ending = agent.run(&mut session, "open the settings", |event| {
        if matches!(event, Event::Step(step) if matches!(step.command, Command::Done { .. })) && !spoken {
            spoken = said.say("now close it again");
        }
    });

    assert_eq!(
        ending,
        Ok(Ending::Done {
            summary: "Closed again.".into()
        })
    );
    let turn = &model.asked()[1].past[0];
    assert_eq!(turn.results, ["done \"Opened.\" (but the person then said more)"]);
    assert_eq!(turn.said, ["now close it again"]);
}

#[test]
fn nothing_can_be_said_when_no_run_is_working() {
    let said = Said::default();
    let model = FakeModel::replying(["wait 1", "done \"Waited.\""]);
    let mut agent = agent(&model).with_said(said.clone());

    // Said before the run: nobody is listening, and the run that follows never hears it.
    assert!(!said.say("too early"));
    agent
        .run(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "wait a little", |_| {})
        .unwrap();

    assert_eq!(model.asked()[1].past[0].said, Vec::<String>::new());
    assert!(!said.say("too late"));
}

#[test]
fn nothing_can_be_said_to_a_run_that_failed() {
    let said = Said::default();
    let model = FakeModel::default();
    let mut agent = agent(&model).with_said(said.clone());

    agent
        .run(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "open the settings", |_| {})
        .unwrap_err();

    assert!(!said.say("are you there?"));
}

const SEND_IT: &str = "ask \"Send this email to Dana?\"";

#[test]
fn a_question_is_waited_on_until_the_person_answers_it() {
    let (screen, input) = (screen(), FakeInput::new());
    let said = Said::default();
    let model = FakeModel::replying([format!("{SEND_IT}\nclick 9 9").as_str(), "click 5 5", "done \"Sent.\""]);
    // The person answers at the third look for an answer.
    let (person, sent) = (said.clone(), input.clone());
    let mut glances = 0;
    let (agent, waits) = timed(&model, move |wait| {
        if wait == GLANCE {
            glances += 1;
            assert_eq!(sent.sent(), [], "something was done before the answer");
            if glances == 3 {
                person.say("Yes");
            }
        }
    });

    let (ending, events) = run(&mut agent.with_said(said), &mut session(&screen, &input, Mode::Drive));

    assert!(matches!(ending, Ok(Ending::Done { .. })));
    assert_eq!(waits.lock().unwrap().iter().filter(|wait| **wait == GLANCE).count(), 3);
    // The line written beside the question is left: only the one written after the answer is done.
    assert_eq!(input.sent(), [Sent::Move(Point::new(5, 5)), Sent::Click(Button::Left)]);
    assert_eq!(events[2], format!("step {SEND_IT}"));
    let turn = &model.asked()[1].past[0];
    assert_eq!(turn.results, [format!("{SEND_IT} (asked)")]);
    assert_eq!(turn.said, ["Yes"]);
}

#[test]
fn a_stop_ends_the_wait_for_an_answer() {
    let input = FakeInput::new();
    let stop = Stop::default();
    let model = FakeModel::replying([SEND_IT]);
    let pressed = stop.clone();
    let (agent, _) = timed(&model, move |_| pressed.ask());

    let (ending, _) = run(&mut agent.with_stop(stop), &mut session(&screen(), &input, Mode::Drive));

    assert_eq!(ending, Ok(Ending::Stopped));
    assert_eq!(input.sent(), []);
    assert_eq!(model.asked().len(), 1);
}

#[test]
fn what_was_said_before_a_question_does_not_answer_it() {
    let said = Said::default();
    let model = FakeModel::replying([SEND_IT, SEND_IT, "done \"Left it.\""]);
    let answering = said.clone();
    // The first pause is the turn's settle; the second is the open question's wait.
    let mut pauses = 0;
    let mut agent = agent(&model).with_said(said.clone()).with_pause(move |_| {
        pauses += 1;
        if pauses == 2 {
            answering.say("send it");
        }
    });
    let mut events = Vec::new();

    let ending = agent
        .run(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "write to Dana", |event| {
            if matches!(event, Event::Asking { turn: 1 }) {
                said.say("yes, the blue one");
            }
            if !matches!(event, Event::Timing { .. }) {
                events.push(told(event));
            }
        })
        .unwrap();

    // What was said before the question was put is not the answer: the first reply is left undone,
    // the question goes out on the next one, and waits for an answer of its own.
    assert_eq!(
        ending,
        Ending::Done {
            summary: "Left it.".into()
        }
    );
    assert!(events.contains(&format!("step {SEND_IT}")), "{events:?}");
    assert_eq!(model.asked().len(), 3);
    assert_eq!(model.asked()[1].past[0].said, ["yes, the blue one"]);
    assert_eq!(model.asked()[2].past[1].results, [format!("{SEND_IT} (asked)")]);
    assert_eq!(model.asked()[2].past[1].said, ["send it"]);
}

#[test]
fn a_question_after_other_commands_is_passed_over() {
    let model = FakeModel::replying([format!("click 4 4\n{SEND_IT}").as_str(), "done \"Clicked.\""]);

    run(&mut agent(&model), &mut session(&screen(), &FakeInput::new(), Mode::Drive))
        .0
        .unwrap();

    assert_eq!(model.asked()[1].past[0].results, ["click 4 4 (carried out)"]);
}

#[test]
fn in_dry_run_a_question_is_shown_and_not_waited_on() {
    let model = FakeModel::replying([SEND_IT]);

    let (ending, events) = run(&mut agent(&model), &mut session(&screen(), &FakeInput::new(), Mode::DryRun));

    assert_eq!(ending, Ok(Ending::Shown));
    assert_eq!(events[2], format!("step {SEND_IT} (shown)"));
}

/// An agent that writes down each wait instead of waiting, and runs `during` in its place.
fn timed(model: &FakeModel, mut during: impl FnMut(Duration) + Send + 'static) -> (Agent<FakeModel>, Arc<Mutex<Vec<Duration>>>) {
    let waits = Arc::new(Mutex::new(Vec::new()));
    let record = waits.clone();
    let agent = Agent::new(model.clone()).with_pause(move |wait| {
        record.lock().unwrap().push(wait);
        during(wait);
    });
    (agent, waits)
}

#[test]
fn it_waits_while_the_person_has_the_mouse_and_then_looks_again() {
    let (screen, input) = (screen(), FakeInput::new());
    let model = FakeModel::replying(["click 10 10\nclick 20 20", "done \"Left it to you.\""]);
    let (mut agent, waits) = timed(&model, |_| {});
    let person = input.clone();
    let mut events = Vec::new();

    // The person takes the mouse as the first click lands, and then leaves it where it is.
    let ending = agent.run(&mut session(&screen, &input, Mode::Drive), "open the settings", |event| {
        if matches!(event, Event::Step(step) if step.line == "click 10 10") {
            person.nudge(Point::new(500, 400));
        }
        keep(&mut events, event);
    });

    assert!(matches!(ending, Ok(Ending::Done { .. })));
    assert_eq!(input.sent(), [Sent::Move(Point::new(10, 10)), Sent::Click(Button::Left)]);
    assert_eq!(
        events,
        [
            "asking 1",
            "aim click 10 10",
            "step click 10 10",
            "waiting",
            "asking 2",
            "aim done \"Left it to you.\"",
            "step done \"Left it to you.\""
        ]
    );
    // A second of the pointer lying still, and then the usual wait for the screen.
    assert_eq!(*waits.lock().unwrap(), [vec![GLANCE; AT_REST], vec![SETTLE]].concat());
    assert_eq!(screen.captures(), 4);
    assert_eq!(
        model.asked()[1].past[0].results,
        [
            "click 10 10 (carried out)",
            "click 20 20 (not carried out: the person used the mouse first)"
        ]
    );
}

#[test]
fn it_goes_on_waiting_for_as_long_as_the_pointer_keeps_moving() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["click 10 10\nclick 20 20", "done \"Left it to you.\""]);
    let person = input.clone();
    // The pointer is somewhere new at each of the first three glances.
    let mut glances = 0;
    let (mut agent, waits) = timed(&model, move |wait| {
        if wait == GLANCE && glances < 3 {
            glances += 1;
            person.nudge(Point::new(500 + glances * 10, 400));
        }
    });
    let person = input.clone();

    agent
        .run(&mut session(&screen(), &input, Mode::Drive), "open the settings", |event| {
            if matches!(event, Event::Step(step) if step.line == "click 10 10") {
                person.nudge(Point::new(500, 400));
            }
        })
        .unwrap();

    let waits = waits.lock().unwrap();
    assert_eq!(waits.iter().filter(|wait| **wait == GLANCE).count(), 3 + AT_REST);
}

#[test]
fn a_stop_ends_the_wait_for_the_mouse() {
    let input = FakeInput::new();
    let stop = Stop::default();
    let model = FakeModel::replying(["click 10 10\nclick 20 20"]);
    let (person, pressed) = (input.clone(), stop.clone());
    // The pointer never lies still, and Stop is pressed at the second glance.
    let mut glances = 0;
    let (agent, _) = timed(&model, move |_| {
        glances += 1;
        person.nudge(Point::new(500 + glances, 400));
        if glances == 2 {
            pressed.ask();
        }
    });
    let mut agent = agent.with_stop(stop);
    let person = input.clone();

    let ending = agent.run(&mut session(&screen(), &input, Mode::Drive), "open the settings", |event| {
        if matches!(event, Event::Step(_)) {
            person.nudge(Point::new(500, 400));
        }
    });

    assert_eq!(ending, Ok(Ending::Stopped));
    assert_eq!(model.asked().len(), 1);
}

#[test]
fn a_mouse_that_only_shivers_is_not_waited_for() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["click 10 10\nclick 20 20", "done \"Clicked both.\""]);
    let person = input.clone();
    let mut events = Vec::new();

    agent(&model)
        .run(&mut session(&screen(), &input, Mode::Drive), "click both", |event| {
            if matches!(event, Event::Step(step) if step.line == "click 10 10") {
                person.nudge(Point::new(12, 9));
            }
            events.push(told(event));
        })
        .unwrap();

    assert!(!events.contains(&"waiting".to_owned()), "{events:?}");
    assert_eq!(input.sent().len(), 4);
}

#[test]
fn the_mouse_moved_during_a_command_without_a_place_is_still_noticed() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["click 10 10\nwait 50\nclick 20 20", "done \"Left it to you.\""]);
    let person = input.clone();

    agent(&model)
        .run(&mut session(&screen(), &input, Mode::Drive), "click both", |event| {
            if matches!(event, Event::Step(step) if step.line == "wait 50") {
                person.nudge(Point::new(500, 400));
            }
        })
        .unwrap();

    assert_eq!(input.sent(), [Sent::Move(Point::new(10, 10)), Sent::Click(Button::Left)]);
}

#[test]
fn the_mouse_moved_between_turns_is_waited_for_before_the_screen_is_looked_at() {
    let (screen, input) = (screen(), FakeInput::new());
    let model = FakeModel::replying(["click 10 10", "click 20 20", "done \"Clicked both.\""]);
    let person = input.clone();
    // The person moves the mouse while the screen is left to settle after the first turn.
    let (mut agent, _) = timed(&model, move |wait| {
        if wait == SETTLE {
            person.nudge(Point::new(500, 400));
        }
    });
    let mut events = Vec::new();

    agent
        .run(&mut session(&screen, &input, Mode::Drive), "click both", |event| {
            keep(&mut events, event);
        })
        .unwrap();

    assert_eq!(events[2..5], ["step click 10 10", "waiting", "asking 2"]);
    // The second turn was asked about a screen the person had finished with, so it is carried out.
    assert_eq!(input.sent().len(), 4);
}

#[test]
fn in_dry_run_the_mouse_is_the_persons_and_is_never_waited_for() {
    let input = FakeInput::new();
    let model = FakeModel::replying(["click 10 10\nclick 20 20"]);
    let person = input.clone();
    let mut events = Vec::new();

    let ending = agent(&model).run(&mut session(&screen(), &input, Mode::DryRun), "click both", |event| {
        person.nudge(Point::new(500, 400));
        events.push(told(event));
    });

    assert_eq!(ending, Ok(Ending::Shown));
    assert!(!events.contains(&"waiting".to_owned()), "{events:?}");
}

#[test]
fn it_gives_up_when_the_turns_run_out() {
    let model = FakeModel::replying(["wait 1", "wait 1", "wait 1"]);
    let mut agent = agent(&model).with_max_turns(2);

    let (ending, _) = run(&mut agent, &mut session(&screen(), &FakeInput::new(), Mode::Drive));

    assert_eq!(ending, Ok(Ending::OutOfTurns));
    assert_eq!(model.asked().len(), 2);
}

#[test]
fn the_screen_is_left_to_settle_between_turns() {
    let waits = Arc::new(Mutex::new(Vec::<Duration>::new()));
    let record = waits.clone();
    let model = FakeModel::replying(["click 1 1", "done \"Clicked.\""]);
    let mut agent = Agent::new(model).with_pause(move |wait| record.lock().unwrap().push(wait));

    agent
        .run(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "click", |_| {})
        .unwrap();

    assert_eq!(*waits.lock().unwrap(), [SETTLE]);
}

#[test]
fn a_model_that_fails_ends_the_run_with_its_reason() {
    let input = FakeInput::new();
    let model = FakeModel::default();
    model.then(Err(ModelError::Refused {
        status: 401,
        message: "The key is not valid.".into(),
    }));

    let (ending, _) = run(&mut agent(&model), &mut session(&screen(), &input, Mode::Drive));

    let error = ending.unwrap_err();
    assert_eq!(error.to_string(), "The model rejected the request (401): The key is not valid.");
    assert_eq!(input.sent(), []);
}

#[test]
fn a_screen_that_cannot_be_captured_ends_the_run_before_the_model_is_asked() {
    let screen = screen();
    screen.break_it();
    let model = FakeModel::replying(["click 1 1"]);

    let (ending, _) = run(&mut agent(&model), &mut session(&screen, &FakeInput::new(), Mode::Drive));

    assert!(matches!(ending, Err(Error::Desktop(DesktopError::Capture(_)))));
    assert_eq!(model.asked(), []);
}

#[test]
fn a_mouse_that_cannot_be_used_ends_the_run() {
    let input = FakeInput::new();
    input.break_it();
    let model = FakeModel::replying(["click 1 1", "done \"Never reached.\""]);

    let (ending, _) = run(&mut agent(&model), &mut session(&screen(), &input, Mode::Drive));

    assert!(matches!(ending, Err(Error::Desktop(DesktopError::Input(_)))));
    assert_eq!(model.asked().len(), 1);
}

#[test]
fn an_ending_is_sent_to_the_app_with_its_reason() {
    let done = Ending::Done { summary: "Opened.".into() };

    assert_eq!(serde_json::to_string(&done).unwrap(), r#"{"reason":"done","summary":"Opened."}"#);
    assert_eq!(serde_json::to_string(&Ending::OutOfTurns).unwrap(), r#"{"reason":"out-of-turns"}"#);
    assert_eq!(serde_json::to_string(&Ending::Shown).unwrap(), r#"{"reason":"shown"}"#);
}

#[test]
fn a_model_that_never_answers_with_a_command_ends_the_run_with_what_it_wrote() {
    let model = FakeModel::replying(["Sure! I can help.", "Let me look.", "I would click Save."]);

    let (ending, events) = run(&mut agent(&model), &mut session(&screen(), &FakeInput::new(), Mode::Drive));

    assert_eq!(ending, Err(Error::Model(ModelError::NotCommands("I would click Save.".into()))));
    assert_eq!(events.iter().filter(|event| event.starts_with("problem")).count(), 2);
}

#[test]
fn a_model_that_writes_nothing_is_said_to_and_ends_the_run_when_it_keeps_at_it() {
    let model = FakeModel::replying(["", "```\n```", " "]);

    let (ending, events) = run(&mut agent(&model), &mut session(&screen(), &FakeInput::new(), Mode::Drive));

    assert_eq!(ending, Err(Error::Model(ModelError::Blank)));
    assert_eq!(
        events[1],
        "problem an empty reply: The model sent an empty reply. Try again, or choose another model."
    );
}

#[test]
fn a_command_between_two_slips_lets_the_run_go_on() {
    let model = FakeModel::replying(["", "", "wait 1", "", "", "done \"Finished.\""]);

    let (ending, _) = run(&mut agent(&model), &mut session(&screen(), &FakeInput::new(), Mode::Drive));

    assert!(matches!(ending, Ok(Ending::Done { .. })));
}

#[test]
fn in_dry_run_a_reply_with_no_command_is_said_at_once() {
    let long = "x".repeat(500);
    let model = FakeModel::replying(["", &long]);
    let mut agent = agent(&model);
    let mut session = session(&screen(), &FakeInput::new(), Mode::DryRun);

    assert_eq!(run(&mut agent, &mut session).0, Err(Error::Model(ModelError::Blank)));
    let error = run(&mut agent, &mut session).0.unwrap_err().to_string();
    assert!(error.ends_with("x…") && error.len() < 250, "{error}");
}

#[test]
fn the_screen_is_looked_at_after_something_was_opened_before_anything_else_is_done() {
    let (screen, input, launcher) = (screen(), FakeInput::new(), FakeLauncher::new(["Notepad"]));
    let model = FakeModel::replying(["open notepad\ntype \"hello\"", "done \"Opened it.\""]);
    let executor = Executor::new(input.clone()).with_launcher(launcher.clone()).with_pause(|_| {});
    let mut session = Session::new(screen, executor);
    session.set_mode(Mode::Drive);

    run(&mut agent(&model), &mut session).0.unwrap();

    assert_eq!(launcher.opened().len(), 1);
    assert_eq!(input.sent(), []);
    assert_eq!(model.asked()[1].past[0].results, ["open notepad (opened the app \"Notepad\")"]);
}

#[test]
fn a_name_that_is_not_installed_goes_back_to_the_model() {
    let launcher = FakeLauncher::new(["Notepad"]);
    let model = FakeModel::replying(["open gmail", "open https://mail.google.com", "done \"Opened it.\""]);
    let executor = Executor::new(FakeInput::new()).with_launcher(launcher.clone()).with_pause(|_| {});
    let mut session = Session::new(screen(), executor);
    session.set_mode(Mode::Drive);

    let (ending, _) = run(&mut agent(&model), &mut session);

    assert!(matches!(ending, Ok(Ending::Done { .. })));
    assert_eq!(
        model.asked()[1].past[0].results,
        ["open gmail (not carried out: no app called \"gmail\" is installed, and it is not an address.)"]
    );
    assert_eq!(launcher.opened(), [Thing::Address("https://mail.google.com".into())]);
}

#[test]
fn each_answer_of_the_model_is_told_of_before_it_is_carried_out() {
    let model = FakeModel::replying(["wait 5", "done \"Finished.\""]);
    let mut events = Vec::new();

    agent(&model)
        .run(&mut session(&screen(), &FakeInput::new(), Mode::Drive), "wait", |event| {
            if !matches!(event, Event::Timing { .. }) {
                events.push(told(event));
            }
        })
        .unwrap();

    assert_eq!(events[..4], ["asking 1", "replied", "aim wait 5", "step wait 5"]);
}

#[test]
fn a_model_that_points_from_0_to_1000_is_followed_to_the_same_place() {
    let (screen, input) = (FakeScreen::new(Size::new(1920, 1080)), FakeInput::new());
    let model = FakeModel::replying(["click 237 251\nclick 0 0\nclick 1000 1000", "done \"ok\""]).on(Scale::Thousandths);
    let mut session = session(&screen, &input, Mode::Drive);

    // In a box, as the app hands it over.
    let ending = Agent::new(Box::new(model) as Box<dyn Model>)
        .with_pause(|_| {})
        .run(&mut session, "save it", |_| {});

    assert_eq!(ending, Ok(Ending::Done { summary: "ok".into() }));
    let click = Sent::Click(Button::Left);
    assert_eq!(
        input.sent(),
        [
            Sent::Move(Point::new(455, 271)),
            click.clone(),
            Sent::Move(Point::new(0, 0)),
            click.clone(),
            Sent::Move(Point::new(1919, 1079)),
            click,
        ]
    );
}

#[test]
fn a_command_by_hand_is_in_pixels_after_a_model_that_is_not() {
    let (screen, input) = (screen(), FakeInput::new());
    let model = FakeModel::replying(["done \"ok\""]).on(Scale::Thousandths);
    let mut session = session(&screen, &input, Mode::Drive);

    agent(&model).run(&mut session, "save it", |_| {}).unwrap();

    assert_eq!(session.plan("click 1200 700").unwrap().at, Some(Point::new(1200, 700)));
}
