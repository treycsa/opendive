use std::sync::{Arc, Mutex};
use std::time::Duration;

use opendive_core::executor::{MAX_WAIT, OPEN_GLANCE, OPEN_LIMIT};
use opendive_core::fakes::{FakeInput, FakeLauncher, Sent};
#[cfg(feature = "chrome-companion")]
use opendive_core::{BrowserCommand, BrowserData, BrowserError, BrowserReply, BrowserRequest, BrowserSnapshot, BrowserTransport};
use opendive_core::{Button, Command, DesktopError, Display, Error, Executor, FrameMap, Key, Mode, Point, Size, Thing};

/// A 960×540 frame of a 1920×1080 display.
const MAP: FrameMap = FrameMap {
    frame: Size::new(960, 540),
    display: Display {
        id: 1,
        origin: Point::new(0, 0),
        size: Size::new(1920, 1080),
        primary: true,
    },
};

fn command(line: &str) -> Command {
    line.parse().unwrap()
}

fn driving(input: &FakeInput) -> Executor<FakeInput> {
    let mut executor = Executor::new(input.clone());
    executor.set_mode(Mode::Drive);
    executor
}

#[cfg(feature = "chrome-companion")]
#[derive(Clone)]
struct StaticBrowserTransport(BrowserReply);

#[cfg(feature = "chrome-companion")]
impl BrowserTransport for StaticBrowserTransport {
    fn send(&mut self, request: BrowserRequest) -> Result<BrowserReply, String> {
        let mut reply = self.0.clone();
        reply.request_id = request.request_id;
        Ok(reply)
    }
}

#[cfg(feature = "chrome-companion")]
#[test]
fn chrome_executor_returns_structured_inspection_and_errors() {
    let success = BrowserReply {
        version: 1,
        request_id: String::new(),
        ok: true,
        data: Some(BrowserData::Inspection {
            snapshot: BrowserSnapshot {
                window_id: Some(4),
                tabs: vec![],
                groups: vec![],
                bookmarks: vec![],
                folders: vec![],
                truncated: false,
            },
        }),
        error: None,
    };
    let mut executor = driving(&FakeInput::new()).with_browser_transport(StaticBrowserTransport(success));
    let command: Command = r#"chrome {"op":"inspect","query":{"tabs":"docs"}}"#.parse().unwrap();
    let step = executor.run(&command, None).unwrap();
    assert!(step.performed);
    let result: BrowserReply = serde_json::from_str(step.result.as_deref().unwrap()).unwrap();
    assert!(result.ok);
    assert!(result.request_id.starts_with("opendive-"));
    assert!(!serde_json::to_string(&step).unwrap().contains("\"result\""));

    let failure = BrowserReply {
        version: 1,
        request_id: String::new(),
        ok: false,
        data: None,
        error: Some(BrowserError::new("stale_tab", "The tab changed.")),
    };
    let mut executor = driving(&FakeInput::new()).with_browser_transport(StaticBrowserTransport(failure));
    let step = executor.run(&command, None).unwrap();
    assert!(!step.performed);
    let result: BrowserReply = serde_json::from_str(step.result.as_deref().unwrap()).unwrap();
    assert!(!result.ok);
    assert_eq!(result.error.unwrap().code, "stale_tab");
}

#[cfg(feature = "chrome-companion")]
#[test]
fn chrome_mutations_are_approved_and_oversized_replies_become_clear_errors() {
    use opendive_core::{BookmarkExpectation, FolderExpectation};

    let command = Command::Chrome {
        command: BrowserCommand::MoveBookmark {
            bookmark: BookmarkExpectation {
                id: "2".into(),
                title: "Guide".into(),
                url: "https://example.test".into(),
                parent_id: "1".into(),
            },
            destination: FolderExpectation {
                id: "4".into(),
                title: "Work".into(),
                parent_id: Some("1".into()),
                path: "Root/Work".into(),
            },
        },
    };
    let mut executor = driving(&FakeInput::new());
    assert!(executor.weigh(&command, None).unwrap().is_some());
    let folder = opendive_core::FolderExpectation {
        id: "1".into(),
        title: "Bookmarks bar".into(),
        parent_id: None,
        path: "Bookmarks bar".into(),
    };
    for command in [
        Command::Chrome {
            command: BrowserCommand::CreateFolder {
                parent: folder.clone(),
                title: "Work".into(),
            },
        },
        Command::Chrome {
            command: BrowserCommand::RenameFolder {
                folder: folder.clone(),
                title: "Projects".into(),
            },
        },
    ] {
        assert!(executor.weigh(&command, None).unwrap().is_some());
    }
    let batch_pin = Command::Chrome {
        command: BrowserCommand::SetPinnedBatch {
            tabs: vec![
                opendive_core::TabExpectation {
                    id: "3".into(),
                    title: "Docs".into(),
                    url: "https://example.test/docs".into(),
                    window_id: 1,
                    pinned: true,
                    group_id: 2,
                },
                opendive_core::TabExpectation {
                    id: "4".into(),
                    title: "Guide".into(),
                    url: "https://example.test/guide".into(),
                    window_id: 1,
                    pinned: true,
                    group_id: 2,
                },
            ],
            pinned: false,
        },
    };
    let approval = executor.weigh(&batch_pin, None).unwrap().unwrap();
    assert!(approval.question.contains("2 Chrome tabs"));

    let long_title = "x".repeat(8_000);
    let large = BrowserReply {
        version: 1,
        request_id: String::new(),
        ok: true,
        data: Some(BrowserData::Inspection {
            snapshot: BrowserSnapshot {
                window_id: Some(4),
                tabs: vec![],
                groups: vec![],
                bookmarks: (0..20)
                    .map(|id| opendive_core::BookmarkRecord {
                        id: id.to_string(),
                        title: long_title.clone(),
                        url: "https://example.test".into(),
                        parent_id: "1".into(),
                        path: "Bookmarks bar/Work".into(),
                    })
                    .collect(),
                folders: vec![],
                truncated: false,
            },
        }),
        error: None,
    };
    let mut executor = driving(&FakeInput::new()).with_browser_transport(StaticBrowserTransport(large));
    let inspect: Command = r#"chrome {"op":"inspect","query":{"tabs":"docs"}}"#.parse().unwrap();
    let step = executor.run(&inspect, None).unwrap();
    assert!(step.performed);
    let result: BrowserReply = serde_json::from_str(step.result.as_deref().unwrap()).unwrap();
    assert_eq!(result.error.unwrap().code, "frame_too_large");
    assert!(step.result.unwrap().len() <= opendive_core::browser::MAX_BROWSER_RESULT_BYTES);
}

#[test]
fn it_starts_in_dry_run() {
    assert_eq!(Executor::new(FakeInput::new()).mode(), Mode::DryRun);
}

#[test]
fn dry_run_says_where_it_would_act_and_touches_nothing() {
    let input = FakeInput::new();
    let mut executor = Executor::new(input.clone());

    let step = executor.run(&command("click 480 270"), Some(&MAP)).unwrap();

    assert_eq!(step.at, Some(Point::new(961, 541)));
    assert!(!step.performed);
    assert_eq!(step.line, "click 480 270");
    assert_eq!(input.sent(), []);
}

#[test]
fn dry_run_does_not_type_or_wait() {
    let input = FakeInput::new();
    let waited = Arc::new(Mutex::new(Vec::new()));
    let record = waited.clone();
    let mut executor = Executor::new(input.clone()).with_pause(move |time| record.lock().unwrap().push(time));

    executor.run(&command("type \"hello\""), None).unwrap();
    executor.run(&command("wait 500"), None).unwrap();

    assert_eq!(input.sent(), []);
    assert_eq!(*waited.lock().unwrap(), []);
}

#[test]
fn drive_moves_to_the_place_then_clicks() {
    let input = FakeInput::new();

    let step = driving(&input).run(&command("click 480 270"), Some(&MAP)).unwrap();

    assert!(step.performed);
    assert_eq!(input.sent(), [Sent::Move(Point::new(961, 541)), Sent::Click(Button::Left)]);
}

#[test]
fn drive_clicks_as_many_times_as_asked_with_the_button_asked_for() {
    let input = FakeInput::new();

    driving(&input).run(&command("click 0 0 right x3"), Some(&MAP)).unwrap();

    let click = Sent::Click(Button::Right);
    assert_eq!(input.sent(), [Sent::Move(Point::new(1, 1)), click.clone(), click.clone(), click]);
}

#[test]
fn drive_moves_scrolls_and_types() {
    let input = FakeInput::new();
    let mut executor = driving(&input);

    executor.run(&command("move 10 10"), Some(&MAP)).unwrap();
    executor.run(&command("scroll 10 10 0 -3"), Some(&MAP)).unwrap();
    executor.run(&command("type \"hi there\""), Some(&MAP)).unwrap();
    let done = executor.run(&command("done \"Said hi\""), Some(&MAP)).unwrap();

    assert_eq!(
        input.sent(),
        [
            Sent::Move(Point::new(21, 21)),
            Sent::Move(Point::new(21, 21)),
            Sent::Scroll { dx: 0, dy: -3 },
            Sent::Text("hi there".into()),
        ]
    );
    assert!(done.performed);
    assert_eq!(done.at, None);
}

#[test]
fn drive_moves_to_where_a_drag_starts_then_drags_to_where_it_ends() {
    let input = FakeInput::new();

    let step = driving(&input).run(&command("drag 10 10 480 270"), Some(&MAP)).unwrap();

    assert!(step.performed);
    assert_eq!(step.at, Some(Point::new(21, 21)));
    let (from, to) = (Point::new(21, 21), Point::new(961, 541));
    assert_eq!(input.sent(), [Sent::Move(from), Sent::Drag { from, to }]);
}

#[test]
fn dry_run_says_where_a_drag_would_start_and_drags_nothing() {
    let input = FakeInput::new();

    let step = Executor::new(input.clone())
        .run(&command("drag 10 10 480 270"), Some(&MAP))
        .unwrap();

    assert!(!step.performed);
    assert_eq!(step.at, Some(Point::new(21, 21)));
    assert_eq!(input.sent(), []);
}

#[test]
fn a_drag_that_ends_off_the_frame_sends_nothing() {
    let input = FakeInput::new();
    let mut executor = driving(&input);

    let error = executor.run(&command("drag 10 10 960 10"), Some(&MAP)).unwrap_err();

    assert_eq!(error.to_string(), "(960, 10) is outside the 960×540 picture of the screen.");
    assert_eq!(executor.plan(&command("drag 10 10 960 10"), Some(&MAP)), Err(error));
    assert_eq!(executor.run(&command("drag 1 2 3 4"), None), Err(Error::NoFrame));
    assert_eq!(input.sent(), []);
}

#[test]
fn drive_presses_the_keys_of_a_shortcut_together_and_moves_nothing() {
    let input = FakeInput::new();

    let step = driving(&input).run(&command("key ctrl+shift+t"), None).unwrap();

    assert!(step.performed);
    assert_eq!(step.at, None);
    assert_eq!(input.sent(), [Sent::Keys(vec![Key::Ctrl, Key::Shift, Key::Char('t')])]);
}

#[test]
fn dry_run_presses_no_key() {
    let input = FakeInput::new();

    let step = Executor::new(input.clone()).run(&command("key enter"), None).unwrap();

    assert!(!step.performed);
    assert_eq!(step.line, "key enter");
    assert_eq!(input.sent(), []);
}

#[test]
fn drive_waits_but_never_longer_than_the_limit() {
    let waited = Arc::new(Mutex::new(Vec::new()));
    let record = waited.clone();
    let mut executor = Executor::new(FakeInput::new()).with_pause(move |time| record.lock().unwrap().push(time));
    executor.set_mode(Mode::Drive);

    executor.run(&command("wait 250"), None).unwrap();
    executor.run(&command("wait 3600000"), None).unwrap();

    assert_eq!(*waited.lock().unwrap(), [Duration::from_millis(250), MAX_WAIT]);
}

#[test]
fn a_command_with_a_place_needs_a_frame_and_one_without_does_not() {
    let input = FakeInput::new();
    let mut executor = driving(&input);

    assert_eq!(executor.run(&command("click 1 2"), None), Err(Error::NoFrame));
    assert_eq!(executor.plan(&command("move 1 2"), None), Err(Error::NoFrame));
    assert!(executor.run(&command("type \"x\""), None).is_ok());
    assert_eq!(
        Error::NoFrame.to_string(),
        "Look at the screen first: this command points at a place on it."
    );
}

#[test]
fn a_place_off_the_frame_sends_nothing() {
    let input = FakeInput::new();

    let error = driving(&input).run(&command("click 960 10"), Some(&MAP)).unwrap_err();

    assert_eq!(error.to_string(), "(960, 10) is outside the 960×540 picture of the screen.");
    assert_eq!(input.sent(), []);
}

#[test]
fn plan_never_acts_even_in_drive() {
    let input = FakeInput::new();

    let step = driving(&input).plan(&command("click 480 270"), Some(&MAP)).unwrap();

    assert!(!step.performed);
    assert_eq!(step.spot.map(|spot| spot.x > 0.5 && spot.x < 0.502), Some(true));
    assert_eq!(input.sent(), []);
}

#[test]
fn input_the_system_refuses_is_an_error() {
    let input = FakeInput::new();
    input.break_it();

    let error = driving(&input).run(&command("click 1 2"), Some(&MAP)).unwrap_err();

    assert_eq!(error, Error::Desktop(DesktopError::Input("the fake is broken".into())));
    assert_eq!(error.to_string(), "The mouse or keyboard could not be used: the fake is broken");
}

/// An executor that can open things, and how long it has waited for them.
fn opening(launcher: &FakeLauncher) -> (Executor<FakeInput>, Arc<Mutex<Duration>>) {
    let waited = Arc::new(Mutex::new(Duration::ZERO));
    let record = waited.clone();
    let mut executor = Executor::new(FakeInput::new())
        .with_launcher(launcher.clone())
        .with_pause(move |time| *record.lock().unwrap() += time);
    executor.set_mode(Mode::Drive);
    (executor, waited)
}

#[test]
fn an_app_is_opened_by_what_the_computer_calls_it_and_never_by_the_text() {
    let launcher = FakeLauncher::new(["Google Chrome"]);
    let (mut executor, _) = opening(&launcher);

    let step = executor.run(&command("open chrome"), None).unwrap();

    assert!(step.performed);
    assert_eq!(step.opens.as_deref(), Some("the app \"Google Chrome\""));
    let [Thing::App(app)] = &launcher.opened()[..] else {
        panic!("one app was to be opened");
    };
    assert_eq!(app.id, "id of Google Chrome");
}

#[test]
fn opening_waits_until_the_window_is_in_front() {
    let launcher = FakeLauncher::new(["Notepad"]).slow(7);
    let (mut executor, waited) = opening(&launcher);

    executor.run(&command("open notepad"), None).unwrap();

    assert_eq!(*waited.lock().unwrap(), OPEN_GLANCE * 8);
}

#[test]
fn opening_does_not_wait_for_ever_and_a_late_window_is_no_failure() {
    let launcher = FakeLauncher::new(["Notepad"]).slow(usize::MAX);
    let (mut executor, waited) = opening(&launcher);

    let step = executor.run(&command("open notepad"), None).unwrap();

    assert!(step.performed);
    assert_eq!(*waited.lock().unwrap(), OPEN_LIMIT);
}

#[test]
fn dry_run_looks_up_what_would_be_opened_and_opens_nothing() {
    let launcher = FakeLauncher::new(["Notepad"]);
    let (mut executor, _) = opening(&launcher);
    executor.set_mode(Mode::DryRun);

    let step = executor.run(&command("open notepad"), None).unwrap();

    assert_eq!(step.opens.as_deref(), Some("the app \"Notepad\""));
    assert!(!step.performed);
    assert!(matches!(executor.run(&command("open word"), None), Err(Error::Open(_))));
    assert_eq!(launcher.opened(), []);
}

#[test]
fn what_is_refused_or_cannot_be_opened_is_an_error_to_go_on_from() {
    let launcher = FakeLauncher::new(["Notepad"]);
    let (mut executor, _) = opening(&launcher);

    for line in ["open file:///C:/x.exe", "open notepad & calc", "open calc.exe"] {
        assert!(matches!(executor.run(&command(line), None), Err(Error::Open(_))), "{line}");
    }
    assert_eq!(launcher.opened(), []);

    launcher.break_it();
    assert_eq!(
        executor.run(&command("open notepad"), None).unwrap_err().to_string(),
        "the app \"Notepad\" could not be opened: the fake is broken"
    );
}
