use opendive_core::{Button, Command, Key, Place, Point, Step};
use opendive_native::steps::{step_place, step_title};

const AT: Place = Place::Pixel(Point { x: 1, y: 2 });

fn click(button: Button, count: u8) -> Command {
    Command::Click { at: AT, button, count }
}

fn scroll(dx: i32, dy: i32) -> Command {
    Command::Scroll { at: AT, dx, dy }
}

fn step(command: Command, at: Option<Point>) -> Step {
    Step {
        line: String::new(),
        command,
        at,
        spot: None,
        control: None,
        opens: None,
        result: None,
        performed: false,
    }
}

#[test]
fn says_each_command_in_a_few_words() {
    let cases = [
        (Command::Move { at: AT }, "Move the pointer".to_owned()),
        (click(Button::Left, 1), "Click".to_owned()),
        (click(Button::Left, 2), "Double-click".to_owned()),
        (click(Button::Left, 3), "Triple-click".to_owned()),
        (click(Button::Right, 1), "Right click".to_owned()),
        (click(Button::Middle, 2), "Middle double-click".to_owned()),
        (
            Command::Open {
                name: "Google Chrome".to_owned(),
            },
            "Open Google Chrome".to_owned(),
        ),
        (
            Command::Open {
                name: format!("https://example.com/{}", "a".repeat(40)),
            },
            format!("Open https://example.com/{}…", "a".repeat(20)),
        ),
        (
            Command::Drag {
                from: AT,
                to: Place::Pixel(Point { x: 30, y: 40 }),
            },
            "Drag".to_owned(),
        ),
        (scroll(0, 3), "Scroll down 3".to_owned()),
        (scroll(0, -2), "Scroll up 2".to_owned()),
        (scroll(4, 0), "Scroll right 4".to_owned()),
        (scroll(-1, 5), "Scroll down 5 and left 1".to_owned()),
        (scroll(0, 0), "Scroll".to_owned()),
        (Command::Type { text: "hello".to_owned() }, "Type “hello”".to_owned()),
        (Command::Key { keys: vec![Key::Enter] }, "Press Enter".to_owned()),
        (
            Command::Key {
                keys: vec![Key::Ctrl, Key::Shift, Key::Char('t')],
            },
            "Press Ctrl+Shift+T".to_owned(),
        ),
        (
            Command::Key {
                keys: vec![Key::Alt, Key::F4],
            },
            "Press Alt+F4".to_owned(),
        ),
        (Command::Key { keys: vec![Key::PageDown] }, "Press Page Down".to_owned()),
        (Command::Wait { ms: 250 }, "Wait 250 ms".to_owned()),
        (Command::Wait { ms: 1500 }, "Wait 1.5 s".to_owned()),
        (
            Command::Ask {
                question: "Send it?".to_owned(),
            },
            "Send it?".to_owned(),
        ),
        (Command::Ask { question: String::new() }, "Go on?".to_owned()),
        (
            Command::Done {
                summary: "Opened the file".to_owned(),
            },
            "Opened the file".to_owned(),
        ),
        (Command::Done { summary: String::new() }, "Done".to_owned()),
    ];
    for (command, title) in cases {
        assert_eq!(step_title(&command), title, "{command:?}");
    }
}

#[test]
fn cuts_long_typed_text_short() {
    let long = Command::Type { text: "a".repeat(41) };
    let whole = Command::Type { text: "a".repeat(40) };

    assert_eq!(step_title(&long), format!("Type “{}…”", "a".repeat(40)));
    assert_eq!(step_title(&whole), format!("Type “{}”", "a".repeat(40)));
}

#[test]
fn cuts_by_letters_and_not_by_bytes() {
    let text = "é".repeat(41);

    assert_eq!(step_title(&Command::Type { text }), format!("Type “{}…”", "é".repeat(40)));
}

#[test]
fn places_a_step_where_it_acts_on_the_screen() {
    let clicked = step(click(Button::Left, 1), Some(Point { x: 960, y: 540 }));

    assert_eq!(step_place(&clicked), "960, 540");
}

#[test]
fn places_a_step_with_no_place_nowhere() {
    let typed = step(Command::Type { text: "hi".to_owned() }, None);

    assert_eq!(step_place(&typed), "");
}
