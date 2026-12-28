mod common;

use common::{DRY_RUN, open, start, strings};
use opendive_core::{Ending, Mode, Point};
use opendive_native::desktop::{Opening, Progress};
use opendive_native::fakes::{FakeDesktop, shot, step};
use opendive_native::panel::Answer;

fn in_drive() -> FakeDesktop {
    let desktop = FakeDesktop::default();
    desktop.current.set(Mode::Drive);
    desktop
}

#[test]
fn starts_with_nothing_looked_at_in_the_mode_the_app_is_in() {
    let window = start(in_drive());

    assert_eq!(window.panel.mode(), Mode::Drive);
    assert!(window.panel.screen().is_none());
    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Drive uses your real mouse and keyboard."
    );
    assert!(window.sent("look").is_empty());
}

#[test]
fn starts_in_dry_run_with_an_empty_picture_when_the_app_is_in_dry_run() {
    let window = open();

    let (shot, looking, aim) = window.panel.screen().expect("dry-run has a picture");
    assert!(shot.is_none() && !looking && aim.is_none());
    assert_eq!(window.panel.look_label(), "Look at the screen");
}

#[test]
fn shows_the_screen_its_size_and_how_long_the_look_took() {
    let mut window = open();

    window.look();

    let (picture, _, _) = window.panel.screen().unwrap();
    assert_eq!(picture, Some(&shot()));
    assert_eq!(window.panel.shot_info().as_deref(), Some("1280 × 720 · 38 ms"));
    assert_eq!(window.sent("look"), strings(&["look"]));
}

#[test]
fn says_it_is_looking_until_the_picture_comes() {
    let mut window = open();

    window.panel.look();
    assert_eq!(window.panel.look_label(), "Looking…");
    window.panel.look();
    assert_eq!(window.sent("look"), strings(&["look"]));

    window.settle();
    assert_eq!(window.panel.look_label(), "Look at the screen");
}

#[test]
fn looks_again_from_the_button_on_the_picture() {
    let mut window = open();
    window.look();

    window.look();

    assert_eq!(window.sent("look"), strings(&["look", "look"]));
}

#[test]
fn writes_a_click_at_the_place_of_the_picture_that_was_clicked() {
    let mut window = open();
    window.look();

    window.panel.pick(Point { x: 640, y: 360 });

    assert_eq!(window.line(), "click 640 360");
    assert!(window.sent("send").is_empty());
}

#[test]
fn writes_what_was_offered_to_try_in_the_box_and_sends_nothing() {
    let mut window = open();

    window.panel.suggest("Open the calculator");

    assert_eq!(window.line(), "Open the calculator");
    assert!(window.sent("send").is_empty());
}

#[test]
fn is_fresh_until_something_is_sent() {
    let mut window = open();
    assert!(window.panel.fresh());

    window.panel.suggest("Open the calculator");
    assert!(window.panel.fresh());

    window.panel.submit();
    assert!(!window.panel.fresh());
}

#[test]
fn runs_the_command_lists_the_step_and_empties_the_box() {
    let mut window = open();
    window.look();

    window.run("click 640 360");

    assert_eq!(window.sent("send"), strings(&["send click 640 360"]));
    assert_eq!(window.list(), strings(&["Click 960, 540 Shown"]));
    assert_eq!(window.line(), "");
}

#[test]
fn marks_on_the_picture_where_the_step_pointed() {
    let mut window = open();
    window.look();

    window.run("click 640 360");

    let (_, _, aim) = window.panel.screen().unwrap();
    let aim = aim.expect("a mark");
    assert!((aim.x * 100.0 - 50.04).abs() < 0.05, "{aim:?}");
    assert!((aim.y * 100.0 - 50.07).abs() < 0.05, "{aim:?}");
}

#[test]
fn does_not_run_an_empty_box() {
    let mut window = open();

    window.run("   ");

    assert!(!window.panel.can_send());
    assert!(window.sent("send").is_empty());
}

#[test]
fn shows_why_a_command_was_refused_and_keeps_what_was_written() {
    let mut window = open();
    let refusal = "Look at the screen first: this command points at a place on it.";
    *window.desktop.refusal.borrow_mut() = refusal.to_owned();

    window.run("click 640 360");

    assert_eq!(window.note(), refusal);
    assert!(window.alert());
    assert_eq!(window.line(), "click 640 360");
    assert!(window.list().is_empty());
}

#[test]
fn clears_the_refusal_once_a_command_runs() {
    let mut window = open();
    *window.desktop.refusal.borrow_mut() = "No display was found.".to_owned();
    window.run("click 1 1");
    window.desktop.refusal.borrow_mut().clear();

    window.run("click 1 1");

    assert!(!window.alert());
    assert_eq!(
        window.note(),
        format!("Listening for speech. In OpenDive, press M when you are not typing to mute. {DRY_RUN}")
    );
}

#[test]
fn shows_why_the_screen_could_not_be_looked_at() {
    let mut window = open();
    let refusal = "The screen could not be captured: access denied";
    *window.desktop.refusal.borrow_mut() = refusal.to_owned();

    window.look();

    assert_eq!(window.note(), refusal);
    assert_eq!(window.panel.screen().unwrap().0, None);
}

#[test]
fn switches_to_drive_tells_the_app_and_says_what_drive_does() {
    let mut window = open();

    window.change_mode(Mode::Drive);

    assert_eq!(window.sent("setMode"), strings(&["setMode drive"]));
    assert_eq!(window.panel.mode(), Mode::Drive);
    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Drive uses your real mouse and keyboard."
    );
}

#[test]
fn has_the_picture_only_in_dry_run_and_not_an_old_one_when_it_comes_back() {
    let mut window = open();
    window.look();

    window.change_mode(Mode::Drive);
    assert!(window.panel.screen().is_none());

    window.change_mode(Mode::DryRun);
    assert_eq!(window.panel.screen().unwrap().0, None);
}

#[test]
fn marks_on_a_new_picture_where_a_command_would_act_and_takes_none_in_drive() {
    let mut window = open();

    window.run("click 10 10");
    assert_eq!(window.sent("look"), strings(&["look"]));
    let (picture, _, aim) = window.panel.screen().unwrap();
    assert!(picture.is_some());
    assert!(aim.is_some());

    window.change_mode(Mode::Drive);
    window.run("click 10 10");
    assert_eq!(window.sent("look"), strings(&["look"]));
    assert_eq!(window.list(), strings(&["Click 15, 15 Shown", "Click 15, 15 Done"]));
}

#[test]
fn shows_the_model_that_goals_are_sent_to() {
    let window = open();

    assert_eq!(window.panel.model_label(), "test-model");
}

#[test]
fn shows_no_model_when_none_is_set_up() {
    let desktop = FakeDesktop::default();
    desktop.model_name.borrow_mut().clear();

    let window = start(desktop);

    assert_eq!(window.panel.model_label(), "Add a model");
    assert!(!window.panel.has_model());
}

// With a goal in plain words.

#[test]
fn sends_the_words_as_they_are_and_says_the_screen_is_being_looked_at() {
    let mut window = open();

    window.run("open the settings");
    window.asking(1);

    assert_eq!(window.sent("send"), strings(&["send open the settings"]));
    assert_eq!(window.list(), strings(&["open the settings", "Looking at the screen"]));
}

#[test]
fn moves_the_goal_into_the_list_once_the_model_is_asked_and_frees_the_box() {
    let mut window = open();
    window.run("open the settings");
    assert_eq!(window.line(), "open the settings");

    window.asking(1);

    assert_eq!(window.line(), "");
    assert_eq!(window.panel.placeholder(), "Add something to the task");
    assert_eq!(window.list()[0], "open the settings");
}

#[test]
fn lists_each_step_as_it_happens() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);

    window.tell(Progress::Step(step("click 640 360", false)));
    assert_eq!(window.list(), strings(&["open the settings", "Click 960, 540 Shown"]));

    window.asking(2);
    assert_eq!(
        window.list(),
        strings(&["open the settings", "Click 960, 540 Shown", "Looking at the screen"])
    );
}

#[test]
fn shows_stop_while_the_goal_is_worked_on_and_asks_the_app_to_stop() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    assert_eq!(window.panel.send_label(), "Say");
    assert_eq!(window.panel.stop_button(), Some(true));

    window.press_stop();
    window.finish(Ending::Stopped);

    assert_eq!(window.sent("stop"), strings(&["stop"]));
    assert_eq!(window.list(), strings(&["open the settings", "Stopped"]));
    assert_eq!(window.panel.stop_button(), None);
    assert_eq!(window.panel.send_label(), "Run");
}

#[test]
fn says_esc_stops_it_while_the_goal_is_worked_on_and_what_the_mode_does_once_it_has_ended() {
    let mut window = open();
    window.run("open the settings");

    window.asking(1);
    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Press Esc to stop."
    );

    window.finish(Ending::Shown);
    assert_eq!(
        window.note(),
        format!("Listening for speech. In OpenDive, press M when you are not typing to mute. {DRY_RUN}")
    );
}

#[test]
fn points_at_the_stop_button_when_another_program_holds_the_esc_key() {
    let mut window = open();
    window.run("open the settings");

    window.tell(Progress::Asking { turn: 1, esc: false });

    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Press Stop to end."
    );
}

#[test]
fn says_it_is_stopping_when_esc_was_pressed_and_the_button_cannot_be_pressed_twice() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);

    // The computer hears the key and tells the panel.
    window.tell(Progress::Stopping);

    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Stopping…"
    );
    assert_eq!(window.panel.stop_button(), Some(false));
    window.press_stop();
    assert!(window.sent("stop").is_empty());

    window.finish(Ending::Stopped);
    assert_eq!(window.list(), strings(&["open the settings", "Stopped"]));
    assert_eq!(
        window.note(),
        format!("Listening for speech. In OpenDive, press M when you are not typing to mute. {DRY_RUN}")
    );
}

#[test]
fn holds_the_mode_as_it_is_while_the_goal_is_worked_on() {
    let mut window = open();

    window.run("open the settings");
    assert!(window.panel.mode_locked());
    window.change_mode(Mode::Drive);
    assert!(window.sent("setMode").is_empty());

    window.finish(Ending::Shown);
    assert!(!window.panel.mode_locked());
}

#[test]
fn ends_with_the_models_own_words_and_empties_the_box() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);

    window.tell(Progress::Step(step("done \"The settings are open.\"", false)));
    window.finish(Ending::Done {
        summary: "The settings are open.".to_owned(),
    });

    assert_eq!(window.list(), strings(&["open the settings", "The settings are open."]));
    assert_eq!(window.line(), "");
}

#[test]
fn says_when_it_gave_up() {
    let mut window = open();
    window.run("open the settings");

    window.finish(Ending::OutOfTurns);

    assert_eq!(window.list(), strings(&["Stopped: ran out of steps before finishing"]));
    assert_eq!(window.line(), "");
}

#[test]
fn lists_a_line_that_was_skipped_with_why_under_it() {
    let mut window = open();
    window.run("open the settings");

    window.tell(Progress::Problem {
        line: "press enter".to_owned(),
        message: "\"press\" is not a command.".to_owned(),
    });

    assert_eq!(window.list(), strings(&["Skipped: press enter \"press\" is not a command."]));
}

#[test]
fn shows_why_the_goal_failed_and_puts_it_back_in_the_box() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);

    window.fail("The model could not be reached: timeout");

    assert_eq!(window.note(), "The model could not be reached: timeout");
    assert_eq!(window.line(), "open the settings");
    assert_eq!(window.list(), strings(&["open the settings"]));
    assert_eq!(window.panel.send_label(), "Run");
}

#[test]
fn says_it_is_waiting_while_the_person_has_the_mouse_until_the_screen_is_looked_at_again() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    window.tell(Progress::Step(step("click 640 360", true)));

    window.tell(Progress::Waiting);
    assert_eq!(
        window.list(),
        strings(&["open the settings", "Click 960, 540 Done", "Waiting while you use the mouse"])
    );

    window.asking(2);
    assert_eq!(
        window.list(),
        strings(&["open the settings", "Click 960, 540 Done", "Looking at the screen"])
    );
}

#[test]
fn says_more_to_the_goal_being_worked_on_and_lists_it() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    window.tell(Progress::Step(step("click 640 360", false)));

    window.run("use the menu instead");

    assert_eq!(window.sent("steer"), strings(&["steer use the menu instead"]));
    assert_eq!(window.sent("send"), strings(&["send open the settings"]));
    assert_eq!(
        window.list(),
        strings(&["open the settings", "Click 960, 540 Shown", "use the menu instead"])
    );
    assert_eq!(window.line(), "");
    assert!(window.panel.stop_button().is_some());
}

#[test]
fn sends_what_is_written_with_the_say_button_while_the_goal_is_worked_on() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    assert!(!window.panel.can_send());

    window.type_line("use the menu instead");

    assert!(window.panel.can_send());
    assert_eq!(window.panel.send_label(), "Say");
}

#[test]
fn keeps_what_was_said_in_the_box_when_the_goal_ended_in_that_moment() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    // The goal has ended on the other side, and the panel has not been told yet.
    window.desktop.end_quietly();

    window.run("use the menu instead");

    assert_eq!(window.line(), "use the menu instead");
    assert_eq!(window.list(), strings(&["open the settings", "Looking at the screen"]));
}

#[test]
fn keeps_what_was_being_written_for_the_next_goal_when_this_one_ends() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    window.type_line("then close it");

    window.finish(Ending::Done {
        summary: "Opened.".to_owned(),
    });

    assert_eq!(window.line(), "then close it");
}

#[test]
fn holds_the_box_until_the_model_is_first_asked() {
    let mut window = open();

    window.run("open the settings");
    window.type_line("something else");
    window.submit();

    assert_eq!(window.sent("send"), strings(&["send open the settings"]));
    assert!(window.sent("steer").is_empty());
}

#[test]
fn puts_the_cursor_back_in_the_box_once_a_goal_ends() {
    let mut window = open();
    window.run("open the settings");
    let before = window.panel.focus();

    window.finish(Ending::Shown);

    assert!(window.panel.focus() > before);
}

// What it costs.

#[test]
fn is_added_up_while_the_goal_is_worked_on_and_listed_with_the_total_once_it_ends() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Press Esc to stop."
    );

    window.pay(1.2, 101.2);
    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Press Esc to stop. Spent $0.012 so far."
    );
    window.pay(0.8, 102.0);
    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Press Esc to stop. Spent $0.02 so far."
    );
    window.finish(Ending::Done {
        summary: "Opened.".to_owned(),
    });

    assert_eq!(window.list().last().unwrap(), "Cost $0.02 · $1.02 in total");
}

#[test]
fn is_listed_for_a_goal_that_failed_and_starts_again_with_the_next_one() {
    let mut window = open();
    // Writing down what was said before the goal is not part of what the goal cost.
    window.pay(50.0, 50.0);
    window.run("open the settings");
    window.asking(1);
    window.pay(1.0, 51.0);
    window.fail("The model could not be reached.");
    assert_eq!(window.list().last().unwrap(), "Cost $0.01 · $0.51 in total");

    window.run("open the settings");
    window.asking(1);
    window.pay(2.0, 53.0);
    window.finish(Ending::Stopped);
    assert_eq!(window.list().last().unwrap(), "Cost $0.02 · $0.53 in total");
}

#[test]
fn is_not_mentioned_when_the_provider_does_not_say() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);

    window.finish(Ending::Stopped);

    assert_eq!(window.list(), strings(&["open the settings", "Stopped"]));
}

// When a step is risky.

fn ask_first() -> common::Window {
    let mut window = open();
    window.run("write to Dana");
    window.asking(1);
    window.tell(Progress::Approval {
        id: 7,
        question: "Click “Send” in Mail?".to_owned(),
    });
    window
}

#[test]
fn says_what_is_about_to_happen_and_that_it_waits() {
    let window = ask_first();

    assert_eq!(
        window.list(),
        strings(&["write to Dana", "Click “Send” in Mail?", "Waiting for your approval"])
    );
    assert_eq!(window.panel.answer(), Some(Answer::Approval(7)));
    assert_eq!(Answer::Approval(7).hint(), "Or tell it what to do instead.");
    assert!(window.sent("approve").is_empty());
}

#[test]
fn lets_that_one_step_go_ahead_with_yes() {
    let mut window = ask_first();
    window.press_yes();

    assert_eq!(window.sent("approve"), strings(&["approve 7"]));
    assert!(window.sent("steer").is_empty());
    assert_eq!(window.list(), strings(&["write to Dana", "Click “Send” in Mail?", "Yes"]));
    assert_eq!(window.panel.answer(), None);

    window.tell(Progress::Approval {
        id: 8,
        question: "Click “Send” in Mail?".to_owned(),
    });
    assert_eq!(window.panel.answer(), Some(Answer::Approval(8)));
    assert_eq!(window.sent("approve"), strings(&["approve 7"]));
}

#[test]
fn takes_no_or_anything_else_that_is_written_as_a_no() {
    let mut window = ask_first();
    window.press_no();
    assert_eq!(window.sent("steer"), strings(&["steer No"]));
    assert_eq!(window.panel.answer(), None);

    window.tell(Progress::Approval {
        id: 8,
        question: "Click “Send” in Mail?".to_owned(),
    });
    window.run("yes, but add Sam first");
    assert_eq!(window.sent("steer"), strings(&["steer No", "steer yes, but add Sam first"]));
    assert!(window.sent("approve").is_empty());
}

#[test]
fn takes_a_yes_that_is_heard_and_one_that_is_written() {
    let mut window = ask_first();
    window.say("Yes.");
    assert_eq!(window.sent("approve"), strings(&["approve 7"]));
    assert!(window.sent("steer").is_empty());
    assert_eq!(window.panel.answer(), None);

    window.tell(Progress::Approval {
        id: 8,
        question: "Click â€œSendâ€ in Mail?".to_owned(),
    });
    window.run("yes");
    assert_eq!(window.sent("approve"), strings(&["approve 7", "approve 8"]));
    assert_eq!(window.line(), "");
}

#[test]
fn offers_nothing_once_it_is_stopping() {
    let mut window = ask_first();

    window.tell(Progress::Stopping);

    assert_eq!(window.panel.answer(), None);
    assert_eq!(window.list().last().unwrap(), "Click “Send” in Mail?");
}

// When it asks something.

fn asked_first() -> common::Window {
    let mut window = open();
    window.run("write to Dana");
    window.asking(1);
    window.tell(Progress::Step(step("ask \"Send this email to Dana?\"", true)));
    window
}

#[test]
fn lists_the_question_whole_and_offers_yes_and_no() {
    let window = asked_first();

    assert_eq!(window.list(), strings(&["write to Dana", "Send this email to Dana?"]));
    assert_eq!(window.panel.answer(), Some(Answer::Question));
    assert_eq!(Answer::Question.hint(), "Or type an answer.");
}

#[test]
fn says_yes_to_the_goal_once() {
    let mut window = asked_first();

    window.press_yes();
    window.press_yes();

    assert_eq!(window.sent("steer"), strings(&["steer Yes"]));
    assert_eq!(window.list(), strings(&["write to Dana", "Send this email to Dana?", "Yes"]));
    assert_eq!(window.panel.answer(), None);
}

#[test]
fn says_no_to_the_goal_once() {
    let mut window = asked_first();

    window.press_no();
    window.press_no();

    assert_eq!(window.sent("steer"), strings(&["steer No"]));
    assert_eq!(window.list(), strings(&["write to Dana", "Send this email to Dana?", "No"]));
    assert_eq!(window.panel.answer(), None);
}

#[test]
fn takes_an_answer_written_in_the_box_and_keeps_what_is_written_there_when_a_button_is_pressed() {
    let mut window = asked_first();
    window.run("not yet, add Sam first");
    assert_eq!(window.sent("steer"), strings(&["steer not yet, add Sam first"]));
    assert_eq!(window.panel.answer(), None);

    window.tell(Progress::Step(step("ask \"Send it now?\"", true)));
    window.type_line("thanks");
    window.press_yes();

    assert_eq!(window.line(), "thanks");
}

#[test]
fn offers_nothing_in_dry_run_or_once_the_goal_has_ended_or_is_stopping() {
    let mut window = asked_first();
    window.tell(Progress::Stopping);
    assert_eq!(window.panel.answer(), None);
    window.finish(Ending::Stopped);
    assert_eq!(window.panel.answer(), None);

    window.run("write to Dana");
    window.asking(1);
    window.tell(Progress::Step(step("ask \"Send this email to Dana?\"", false)));
    assert_eq!(window.panel.answer(), None);
}

#[test]
fn does_not_look_at_the_screen_again_for_a_question_alone() {
    let mut window = asked_first();

    window.finish(Ending::Stopped);

    assert!(window.sent("look").is_empty());
}

#[test]
fn marks_where_a_goal_would_have_acted_once_it_was_shown() {
    let mut window = open();
    window.run("open the settings");
    window.tell(Progress::Step(step("click 10 10", false)));
    assert!(window.sent("look").is_empty());

    window.finish(Ending::Shown);

    assert_eq!(window.sent("look"), strings(&["look"]));
    assert!(window.panel.screen().unwrap().2.is_some());
    assert_eq!(window.list(), strings(&["Click 15, 15 Shown"]));
}

#[test]
fn marks_where_a_goal_would_have_acted_even_when_the_new_look_failed() {
    let mut window = open();
    window.run("open the settings");
    window.tell(Progress::Step(step("click 10 10", false)));
    *window.desktop.refusal.borrow_mut() = "No display was found.".to_owned();

    window.finish(Ending::Shown);

    assert_eq!(window.note(), "No display was found.");
    assert!(window.panel.screen().unwrap().2.is_some());
}

// Shown from the shortcut or the tray.

#[test]
fn puts_the_cursor_in_the_box_and_keeps_what_was_written_there() {
    let mut window = open();
    window.type_line("half a goal");
    let before = window.panel.focus();

    window.opened(Opening::Box);

    assert!(window.panel.focus() > before);
    assert_eq!(window.line(), "half a goal");
    assert!(window.sent("send").is_empty());
}

#[test]
fn opens_the_settings_with_the_shortcut_in_them() {
    let mut window = open();

    window.opened(Opening::Settings);

    let settings = window.panel.settings().expect("the settings are open");
    assert_eq!(settings.shortcut.button().as_deref(), Some("Ctrl+Shift+Space"));
}

#[test]
fn starts_and_stops_nothing_while_a_goal_is_worked_on_and_leaves_the_settings_shut() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);

    window.opened(Opening::Box);
    window.opened(Opening::Settings);

    assert!(window.panel.settings().is_none());
    assert_eq!(window.sent("send"), strings(&["send open the settings"]));
    assert!(window.sent("stop").is_empty());
}

// The version, and the window.

#[test]
fn says_nothing_about_versions_when_this_is_the_newest() {
    let window = open();

    assert_eq!(window.sent("update"), strings(&["update"]));
    assert_eq!(window.panel.newer(), None);
}

#[test]
fn says_when_a_newer_version_is_out_and_opens_the_account_page_for_it() {
    let desktop = FakeDesktop::default();
    *desktop.newer.borrow_mut() = "0.2.0".to_owned();
    let mut window = start(desktop);
    assert_eq!(window.panel.newer().as_deref(), Some("Version 0.2.0 is available"));

    window.panel.get_update();

    assert_eq!(window.sent("getUpdate"), strings(&["getUpdate"]));
}

#[test]
fn says_why_the_account_page_could_not_be_opened() {
    let desktop = FakeDesktop::default();
    *desktop.newer.borrow_mut() = "0.2.0".to_owned();
    let mut window = start(desktop);
    *window.desktop.refusal.borrow_mut() = "The browser could not be opened: no browser".to_owned();

    window.panel.get_update();

    assert_eq!(window.note(), "The browser could not be opened: no browser");
}

#[test]
fn minimizes_and_closes_its_window() {
    let mut window = open();

    window.panel.minimize();
    window.panel.close();

    let requests = window.requests();
    assert_eq!(requests[requests.len() - 2..], strings(&["minimize", "close"]));
}
