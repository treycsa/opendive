#[cfg(feature = "chrome-companion")]
use opendive_core::{BrowserCommand, BrowserQuery};
use opendive_core::{Button, Command, Key, ParseError, Place, Point, Written};

fn parse(line: &str) -> Result<Command, ParseError> {
    line.parse()
}

fn at(x: i32, y: i32) -> Place {
    Point::new(x, y).into()
}

fn open(name: &str) -> Command {
    Command::Open { name: name.into() }
}

#[cfg(feature = "chrome-companion")]
#[test]
fn chrome_command_is_bounded_typed_and_round_trips_through_display() {
    let command = Command::Chrome {
        command: BrowserCommand::Inspect {
            query: BrowserQuery {
                tabs: Some("docs".into()),
                ..BrowserQuery::default()
            },
        },
    };
    assert_eq!(command.to_string().parse::<Command>(), Ok(command.clone()));
    assert_eq!(command.at(), None);
    assert!(opendive_core::command::USAGES.contains(&"chrome JSON"));
    assert!("chrome {\"op\":\"unknown\"}".parse::<Command>().is_err());
    assert!(r#"chrome {"op":"create_folder","parent":{"id":"1","title":"Bookmarks bar","parent_id":null,"path":"Bookmarks bar"},"title":"Work"}"#
        .parse::<Command>()
        .is_ok());
    assert!(r#"chrome {"op":"rename_folder","folder":{"id":"9","title":"Work","parent_id":"1","path":"Bookmarks bar/Work"},"title":"Projects"}"#
        .parse::<Command>()
        .is_ok());
    assert!(r#"chrome {"op":"move_bookmarks","bookmarks":[{"id":"3","title":"Docs","url":"https://example.test/docs","parent_id":"1"},{"id":"4","title":"Guide","url":"https://example.test/guide","parent_id":"1"}],"destination":{"id":"9","title":"Work","parent_id":"2","path":"Bookmarks bar/Work"}}"#
        .parse::<Command>()
        .is_ok());
    assert!(r#"chrome {"op":"set_pinned_batch","tabs":[{"id":"3","title":"Docs","url":"https://example.test/docs","window_id":1,"pinned":true,"group_id":-1},{"id":"4","title":"Guide","url":"https://example.test/guide","window_id":1,"pinned":true,"group_id":-1}],"pinned":false}"#
        .parse::<Command>()
        .is_ok());
    assert!(
        format!("chrome {}", " ".repeat(opendive_core::browser::MAX_BROWSER_COMMAND_BYTES + 1))
            .parse::<Command>()
            .is_err()
    );
}

#[test]
fn reads_each_command() {
    assert_eq!(parse("move 10 20"), Ok(Command::Move { at: at(10, 20) }));
    assert_eq!(
        parse("click 640 360"),
        Ok(Command::Click {
            at: at(640, 360),
            button: Button::Left,
            count: 1
        })
    );
    assert_eq!(
        parse("double 5 6"),
        Ok(Command::Click {
            at: at(5, 6),
            button: Button::Left,
            count: 2
        })
    );
    assert_eq!(
        parse("drag 10 20 300 400"),
        Ok(Command::Drag {
            from: at(10, 20),
            to: at(300, 400)
        })
    );
    assert_eq!(
        parse("scroll 100 200 0 -3"),
        Ok(Command::Scroll {
            at: at(100, 200),
            dx: 0,
            dy: -3
        })
    );
    assert_eq!(
        parse("type \"hello world\""),
        Ok(Command::Type {
            text: "hello world".into()
        })
    );
    assert_eq!(parse("key enter"), Ok(Command::Key { keys: vec![Key::Enter] }));
    assert_eq!(parse("wait 250"), Ok(Command::Wait { ms: 250 }));
    assert_eq!(parse("open Visual Studio Code"), Ok(open("Visual Studio Code")));
    assert_eq!(
        parse("ask \"Send it?\""),
        Ok(Command::Ask {
            question: "Send it?".into()
        })
    );
    assert_eq!(
        parse("done \"Opened the file\""),
        Ok(Command::Done {
            summary: "Opened the file".into()
        })
    );
}

#[test]
fn a_control_by_its_number_stands_in_place_of_x_and_y() {
    let control = Place::Control { control: 12 };
    assert_eq!(
        parse("click #12 right x2"),
        Ok(Command::Click {
            at: control,
            button: Button::Right,
            count: 2
        })
    );
    assert_eq!(
        parse("drag #12 30 40"),
        Ok(Command::Drag {
            from: control,
            to: at(30, 40)
        })
    );
    for line in ["move #12", "click #12", "scroll #12 0 -3", "drag 1 2 #12", "drag #12 #7"] {
        assert_eq!(parse(line).map(|command| command.to_string()), Ok(line.to_owned()));
    }
    for line in [
        "click #",
        "click #x",
        "click #-1",
        "click # 12",
        "move #12 5",
        "drag #12",
        "scroll #12 3",
    ] {
        assert!(matches!(parse(line), Err(ParseError::Usage(_))), "{line}");
    }
}

#[test]
fn a_click_takes_a_button_and_a_count_in_either_order() {
    let right_twice = Ok(Command::Click {
        at: at(1, 2),
        button: Button::Right,
        count: 2,
    });
    assert_eq!(parse("click 1 2 right x2"), right_twice);
    assert_eq!(parse("click 1 2 x2 right"), right_twice);
    assert_eq!(
        parse("click 1 2 middle"),
        Ok(Command::Click {
            at: at(1, 2),
            button: Button::Middle,
            count: 1
        })
    );
    assert_eq!(
        parse("click 1 2 x3"),
        Ok(Command::Click {
            at: at(1, 2),
            button: Button::Left,
            count: 3
        })
    );
}

#[test]
fn a_key_is_pressed_alone_or_with_others_held() {
    let keys = |keys: &[Key]| Ok(Command::Key { keys: keys.to_vec() });
    assert_eq!(parse("key win"), keys(&[Key::Win]));
    assert_eq!(parse("key ctrl+l"), keys(&[Key::Ctrl, Key::Char('l')]));
    assert_eq!(parse("key ctrl+shift+t"), keys(&[Key::Ctrl, Key::Shift, Key::Char('t')]));
    assert_eq!(parse("key alt+f4"), keys(&[Key::Alt, Key::F4]));
    assert_eq!(parse("key 7"), keys(&[Key::Char('7')]));
    assert_eq!(parse("key pagedown"), keys(&[Key::PageDown]));
}

#[test]
fn a_key_is_the_same_in_either_case() {
    assert_eq!(parse("key Ctrl+L"), parse("key ctrl+l"));
    assert_eq!(parse("key ENTER"), parse("key enter"));
}

#[test]
fn every_named_key_is_read_and_printed_by_its_name() {
    let names: Vec<String> = Key::names().collect();

    assert_eq!(names.len(), 29);
    for name in names {
        let line = format!("key {name}");
        assert_eq!(parse(&line).map(|command| command.to_string()), Ok(line));
    }
}

#[test]
fn a_key_that_is_not_one_says_how_to_write_it() {
    for line in [
        "key",
        "key enter tab",
        "key ctrl + l",
        "key entr",
        "key ctrl+",
        "key +l",
        "key ctrl++",
        // Only the last key may be one that is not held.
        "key enter+tab",
        "key a+ctrl",
        // Esc stops a run, so a run cannot press it.
        "key escape",
        "key esc",
        "key é",
        "key f13",
    ] {
        assert_eq!(parse(line), Err(ParseError::Usage("key [ctrl+][shift+][alt+][win+]KEY")), "{line}");
    }
}

#[test]
fn spaces_around_a_command_do_not_matter() {
    assert_eq!(
        parse("  click   7   8  "),
        Ok(Command::Click {
            at: at(7, 8),
            button: Button::Left,
            count: 1
        })
    );
    assert_eq!(parse("type   \"a  b\"  "), Ok(Command::Type { text: "a  b".into() }));
}

#[test]
fn quoted_text_keeps_quotes_slashes_and_new_lines() {
    assert_eq!(parse(r#"type "say \"hi\"""#), Ok(Command::Type { text: "say \"hi\"".into() }));
    assert_eq!(parse(r#"type "C:\\Users""#), Ok(Command::Type { text: "C:\\Users".into() }));
    assert_eq!(
        parse(r#"type "one\ntwo\tthree""#),
        Ok(Command::Type {
            text: "one\ntwo\tthree".into()
        })
    );
    assert_eq!(parse(r#"type """#), Ok(Command::Type { text: String::new() }));
}

#[test]
fn an_empty_line_asks_for_a_command() {
    assert_eq!(parse(""), Err(ParseError::Empty));
    assert_eq!(parse("   "), Err(ParseError::Empty));
    assert_eq!(ParseError::Empty.to_string(), "Write a command, such as: click 640 360");
}

#[test]
fn an_unknown_word_is_named_in_the_error() {
    let error = parse("tap 1 2").unwrap_err();
    assert_eq!(error, ParseError::Unknown("tap".into()));
    assert_eq!(
        error.to_string(),
        "\"tap\" is not a command. Use move, click, double, drag, scroll, type, key, open, wait, ask or done."
    );
}

#[test]
fn a_badly_written_command_says_how_to_write_it() {
    for line in [
        "click",
        "click 1",
        "click -1 2",
        "click 1.5 2",
        "click 1 2 left right",
        "click 1 2 x2 x3",
        "click 1 2 x0",
        "click 1 2 x4",
        "click 1 2 twice",
    ] {
        assert_eq!(parse(line), Err(ParseError::Usage("click X Y [left|right|middle] [xN]")), "{line}");
    }
    assert_eq!(parse("move 1"), Err(ParseError::Usage("move X Y")));
    assert_eq!(parse("move 1 2 3"), Err(ParseError::Usage("move X Y")));
    assert_eq!(parse("double 1 2 right"), Err(ParseError::Usage("double X Y")));
    for line in [
        "drag",
        "drag 1 2",
        "drag 1 2 3",
        "drag 1 2 3 4 5",
        "drag 1 2 -3 4",
        "drag 1 2 here there",
    ] {
        assert_eq!(parse(line), Err(ParseError::Usage("drag X1 Y1 X2 Y2")), "{line}");
    }
    assert_eq!(parse("scroll 1 2 3"), Err(ParseError::Usage("scroll X Y DX DY")));
    assert_eq!(parse("scroll 1 2 up down"), Err(ParseError::Usage("scroll X Y DX DY")));
    assert_eq!(parse("wait"), Err(ParseError::Usage("wait MS")));
    assert_eq!(parse("wait -5"), Err(ParseError::Usage("wait MS")));
    assert_eq!(parse("wait soon"), Err(ParseError::Usage("wait MS")));
    assert_eq!(parse("click 1 2").map(|_| ()), Ok(()));
    assert_eq!(ParseError::Usage("wait MS").to_string(), "Write it as: wait MS");
}

#[test]
fn text_must_be_in_one_pair_of_quotes() {
    for line in [
        "type",
        "type hello",
        "type \"hello",
        "type \"hello\" there",
        r#"type "a\qb""#,
        r#"type "end\"#,
    ] {
        assert_eq!(parse(line), Err(ParseError::Usage("type \"text\"")), "{line}");
    }
    assert_eq!(parse("ask them"), Err(ParseError::Usage("ask \"question\"")));
    assert_eq!(parse("done finished"), Err(ParseError::Usage("done \"summary\"")));
}

#[test]
fn a_command_prints_as_a_line_that_reads_back_the_same() {
    for (line, printed) in [
        ("move 10 20", "move 10 20"),
        ("click 640 360", "click 640 360"),
        ("click 1 2 x2 right", "click 1 2 right x2"),
        ("double 5 6", "click 5 6 x2"),
        ("drag 10 20 300 400", "drag 10 20 300 400"),
        ("scroll 100 200 0 -3", "scroll 100 200 0 -3"),
        (r#"type "say \"hi\"\n""#, r#"type "say \"hi\"\n""#),
        ("key Ctrl+Shift+T", "key ctrl+shift+t"),
        ("wait 250", "wait 250"),
        ("open \"Word\"", "open Word"),
        ("Open Amazon.com.", "open Amazon.com"),
        (r#"ask "Send \"Hi\" to Dana?""#, r#"ask "Send \"Hi\" to Dana?""#),
        (r#"done "C:\\ is open""#, r#"done "C:\\ is open""#),
    ] {
        let command = parse(line).unwrap();
        assert_eq!(command.to_string(), printed);
        assert_eq!(parse(printed), Ok(command));
    }
}

#[test]
fn what_is_opened_is_read_without_quotes_or_the_full_stop_of_speech() {
    for line in [
        "open Word",
        "open Word.",
        "Open  Word!",
        "open \"Word\"",
        "open \"Word.\"",
        "open 'Word'.",
    ] {
        assert_eq!(parse(line), Ok(open("Word")), "{line}");
    }
    assert_eq!(parse("open \"\""), Err(ParseError::Usage("open NAME or ADDRESS")));
}

#[test]
fn only_pointer_commands_have_a_place() {
    assert_eq!(parse("move 3 4").unwrap().at(), Some(at(3, 4)));
    assert_eq!(parse("click 3 4").unwrap().at(), Some(at(3, 4)));
    assert_eq!(parse("scroll 3 4 0 1").unwrap().at(), Some(at(3, 4)));
    // A drag points at where it starts.
    assert_eq!(parse("drag 3 4 50 60").unwrap().at(), Some(at(3, 4)));
    assert_eq!(parse("type \"x\"").unwrap().at(), None);
    assert_eq!(parse("key enter").unwrap().at(), None);
    assert_eq!(parse("wait 1").unwrap().at(), None);
    assert_eq!(parse("done \"x\"").unwrap().at(), None);
}

#[test]
fn a_line_that_parses_is_read_as_a_command() {
    assert!(matches!(Written::read("click 640 360"), Written::Command(Command::Click { .. })));
    assert!(matches!(Written::read("wait 5"), Written::Command(Command::Wait { ms: 5 })));
    assert!(matches!(Written::read("key ctrl+c"), Written::Command(Command::Key { .. })));
    assert_eq!(Written::read("open the settings"), Written::Command(open("the settings")));
}

#[test]
fn plain_words_are_read_as_a_goal_even_when_they_start_like_a_command() {
    for words in [
        "opening hours of the library",
        "click the Save button",
        "type hello into the search box",
        "click the 2nd link",
        "wait a second",
        "drag the file into the folder",
        "key in my password",
    ] {
        assert_eq!(Written::read(words), Written::Goal, "{words}");
    }
}

#[test]
fn a_command_with_a_part_missing_is_mistyped_not_a_goal() {
    for line in [
        "click 640",
        "click",
        "move 10",
        "scroll 5 5 1",
        "double 1 2 3",
        "click 5 5 right x9 7",
        "drag 1 2 3",
        "drag #3",
        "open",
        "key",
        "key entr",
        "key escape",
        "  ",
    ] {
        assert!(matches!(Written::read(line), Written::Mistyped(_)), "{line}");
    }
}
