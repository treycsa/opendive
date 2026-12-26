use opendive_core::fakes::{FakeInput, FakeScreen, Sent};
use opendive_core::{Button, Command, DesktopError, Display, Error, Executor, Mode, ParseError, Point, Scale, Session, Size};

fn session(screen: &FakeScreen, input: &FakeInput) -> Session<FakeScreen, FakeInput> {
    Session::new(screen.clone(), Executor::new(input.clone()))
}

fn full_hd() -> FakeScreen {
    FakeScreen::new(Size::new(1920, 1080))
}

#[test]
fn looking_takes_one_picture_no_wider_than_asked() {
    let screen = full_hd();
    let mut session = session(&screen, &FakeInput::new());

    let frame = session.look(960).unwrap();

    assert_eq!(frame.size(), Size::new(960, 540));
    assert_eq!(frame.display().size, Size::new(1920, 1080));
    assert_eq!(screen.captures(), 1);
}

#[test]
fn a_command_points_at_the_frame_last_looked_at() {
    let input = FakeInput::new();
    let mut session = session(&full_hd(), &input);
    session.set_mode(Mode::Drive);

    session.look(960).unwrap();
    session.act("click 480 270").unwrap();
    session.look(1920).unwrap();
    session.act("click 480 270").unwrap();

    assert_eq!(
        input.sent(),
        [
            Sent::Move(Point::new(961, 541)),
            Sent::Click(Button::Left),
            Sent::Move(Point::new(480, 270)),
            Sent::Click(Button::Left),
        ]
    );
}

#[test]
fn a_thousandths_command_maps_to_the_matching_pixel_of_a_fast_frame() {
    let input = FakeInput::new();
    let mut session = session(&full_hd(), &input);
    session.set_mode(Mode::Drive);
    session.set_scale(Scale::Thousandths);

    let frame = session.look(768).unwrap();
    session.act("click 500 579").unwrap();

    assert_eq!(frame.size(), Size::new(768, 432));
    assert_eq!(input.sent(), [Sent::Move(Point::new(960, 625)), Sent::Click(Button::Left)]);
}

#[test]
fn a_dense_display_is_clicked_in_its_own_units() {
    // Pictured at 3840×2160, shown to the model at 1280×720, clicked in 1920×1080 units.
    let input = FakeInput::new();
    let mut session = session(&full_hd().dense(2), &input);
    session.set_mode(Mode::Drive);

    let frame = session.look(1280).unwrap();
    session.act("move 1279 719").unwrap();

    assert_eq!(frame.size(), Size::new(1280, 720));
    assert_eq!(input.sent(), [Sent::Move(Point::new(1919, 1079))]);
}

#[test]
fn it_looks_at_the_main_display() {
    let side = Display {
        id: 7,
        origin: Point::new(-1280, 0),
        size: Size::new(1280, 720),
        primary: false,
    };
    let main = Display {
        id: 8,
        origin: Point::new(0, 0),
        size: Size::new(1920, 1080),
        primary: true,
    };
    let mut session = session(&FakeScreen::with_displays(vec![side, main]), &FakeInput::new());

    assert_eq!(session.look(4000).unwrap().display(), main);
}

#[test]
fn selecting_a_display_uses_its_frame_and_clears_old_coordinates() {
    let side = Display {
        id: 7,
        origin: Point::new(-1280, 0),
        size: Size::new(1280, 720),
        primary: false,
    };
    let main = Display {
        id: 8,
        origin: Point::new(0, 0),
        size: Size::new(1920, 1080),
        primary: true,
    };
    let input = FakeInput::new();
    let mut session = session(&FakeScreen::with_displays(vec![side, main]), &input);
    session.look(1280).unwrap();

    session.select_display(side.id).unwrap();

    assert_eq!(session.plan("click 1 1"), Err(Error::NoFrame));
    assert_eq!(session.look(1280).unwrap().display(), side);
    session.set_mode(Mode::Drive);
    session.act("move 1 1").unwrap();
    assert_eq!(input.sent(), [Sent::Move(Point::new(-1279, 1))]);
}

#[test]
fn a_side_monitor_above_and_left_is_clicked_at_its_scaled_place() {
    let side = Display {
        id: 7,
        origin: Point::new(-1280, -720),
        size: Size::new(1280, 720),
        primary: false,
    };
    let main = Display {
        id: 8,
        origin: Point::new(0, 0),
        size: Size::new(1920, 1080),
        primary: true,
    };
    let input = FakeInput::new();
    let mut session = session(&FakeScreen::with_displays(vec![side, main]), &input);
    session.select_display(side.id).unwrap();
    session.set_mode(Mode::Drive);

    // Half-width picture: one frame pixel is two display units, from a monitor above and left of the main one.
    // A pixel maps by its middle: 100 of 640 -> 201 of 1280, so -1280 + 201 = -1079.
    let frame = session.look(640).unwrap();
    assert_eq!(frame.size(), Size::new(640, 360));
    session.act("click 100 50").unwrap();

    assert_eq!(
        input.sent(),
        [Sent::Move(Point::new(-1079, -619)), Sent::Click(Button::Left)]
    );
}

#[test]
fn a_selected_display_that_was_unplugged_is_not_replaced_silently() {
    let side = Display {
        id: 7,
        origin: Point::new(-1280, 0),
        size: Size::new(1280, 720),
        primary: false,
    };
    let screen = FakeScreen::with_displays(vec![side]);
    let mut session = session(&screen, &FakeInput::new());
    session.select_display(side.id).unwrap();
    screen.disconnect(side.id);

    assert_eq!(session.look(1280), Err(Error::Desktop(DesktopError::NoDisplay)));
}

#[test]
fn with_no_main_display_it_looks_at_the_first() {
    let only = Display {
        id: 7,
        origin: Point::new(-1280, 0),
        size: Size::new(1280, 720),
        primary: false,
    };
    let input = FakeInput::new();
    let mut session = session(&FakeScreen::with_displays(vec![only]), &input);
    session.set_mode(Mode::Drive);

    session.look(4000).unwrap();
    session.act("move 0 0").unwrap();

    assert_eq!(input.sent(), [Sent::Move(Point::new(-1280, 0))]);
}

#[test]
fn a_computer_with_no_display_cannot_be_looked_at() {
    let mut session = session(&FakeScreen::with_displays(vec![]), &FakeInput::new());

    let error = session.look(960).unwrap_err();

    assert_eq!(error, Error::Desktop(DesktopError::NoDisplay));
    assert_eq!(error.to_string(), "No display was found.");
}

#[test]
fn a_capture_the_system_refuses_is_an_error_and_keeps_the_last_frame() {
    let screen = full_hd();
    let mut session = session(&screen, &FakeInput::new());
    session.look(960).unwrap();
    screen.break_it();

    let error = session.look(960).unwrap_err();

    assert_eq!(error.to_string(), "The screen could not be captured: the fake is broken");
    assert!(session.act("click 1 1").is_ok());
}

#[test]
fn pointing_before_looking_is_refused() {
    let input = FakeInput::new();
    let mut session = session(&full_hd(), &input);
    session.set_mode(Mode::Drive);

    assert_eq!(session.act("click 1 1"), Err(Error::NoFrame));
    assert_eq!(session.plan("click 1 1"), Err(Error::NoFrame));
    assert_eq!(input.sent(), []);
}

#[test]
fn a_line_that_is_not_a_command_is_refused() {
    let mut session = session(&full_hd(), &FakeInput::new());

    assert_eq!(
        session.act("press the button"),
        Err(Error::Parse(ParseError::Unknown("press".into())))
    );
    assert_eq!(session.plan(""), Err(Error::Parse(ParseError::Empty)));
}

#[test]
fn it_starts_in_dry_run_and_the_mode_can_be_changed() {
    let input = FakeInput::new();
    let mut session = session(&full_hd(), &input);
    session.look(960).unwrap();

    assert_eq!(session.mode(), Mode::DryRun);
    assert!(!session.act("click 1 1").unwrap().performed);
    assert_eq!(input.sent(), []);

    session.set_mode(Mode::Drive);
    assert_eq!(session.mode(), Mode::Drive);
    assert!(session.act("click 1 1").unwrap().performed);
    assert_eq!(input.sent().len(), 2);
}

#[test]
fn planning_never_acts() {
    let input = FakeInput::new();
    let mut session = session(&full_hd(), &input);
    session.set_mode(Mode::Drive);
    session.look(960).unwrap();

    let step = session.plan("click 480 270").unwrap();

    assert!(!step.performed);
    assert_eq!(step.at, Some(Point::new(961, 541)));
    assert_eq!(input.sent(), []);
}

/// A step is written as JSON in this shape, which what reads it relies on.
#[test]
fn a_step_is_sent_to_the_window_in_this_shape() {
    let mut session = session(&FakeScreen::new(Size::new(1000, 500)), &FakeInput::new());
    session.look(1000).unwrap();

    let click = serde_json::to_value(session.act("click 499 249 right x2").unwrap()).unwrap();
    let typed = serde_json::to_value(session.act("type \"hi\"").unwrap()).unwrap();
    let pressed = serde_json::to_value(session.act("key ctrl+l").unwrap()).unwrap();
    let dragged = serde_json::to_value(session.act("drag 10 20 499 249").unwrap()).unwrap();

    assert_eq!(
        click,
        serde_json::json!({
            "line": "click 499 249 right x2",
            "command": { "kind": "click", "at": { "x": 499, "y": 249 }, "button": "right", "count": 2 },
            "at": { "x": 499, "y": 249 },
            "spot": { "x": 0.4995, "y": 0.499 },
            "performed": false,
        })
    );
    assert_eq!(
        typed,
        serde_json::json!({
            "line": "type \"hi\"",
            "command": { "kind": "type", "text": "hi" },
            "at": null,
            "spot": null,
            "performed": false,
        })
    );
    assert_eq!(pressed["command"], serde_json::json!({ "kind": "key", "keys": ["ctrl", "l"] }));
    assert_eq!(
        dragged["command"],
        serde_json::json!({ "kind": "drag", "from": { "x": 10, "y": 20 }, "to": { "x": 499, "y": 249 } })
    );
    // The place of a drag, for the pointer the overlay draws, is where it starts.
    assert_eq!(dragged["at"], serde_json::json!({ "x": 10, "y": 20 }));
    assert_eq!(
        serde_json::from_value::<Command>(pressed["command"].clone()).unwrap(),
        "key ctrl+l".parse().unwrap()
    );
    assert_eq!(serde_json::to_value(Mode::DryRun).unwrap(), "dry-run");
    assert_eq!(serde_json::from_value::<Mode>("drive".into()).unwrap(), Mode::Drive);
}
