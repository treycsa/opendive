mod common;

use common::{DRY_RUN, ctrl_space, open, start, strings};
use opendive_core::{Ending, Mode};
use opendive_native::desktop::{Progress, SpeechSpeed};
use opendive_native::fakes::{FakeDesktop, step};
use opendive_native::panel::{Answer, Offer, VOICE_READY, Voice};
use opendive_native::shortcut::KeyPress;

fn heard(window: &common::Window) -> Vec<String> {
    window
        .requests()
        .into_iter()
        .filter(|request| request == "listen" || request == "stopListening")
        .collect()
}

fn without_voice() -> FakeDesktop {
    let desktop = FakeDesktop::default();
    desktop.no_voice.set(true);
    desktop
}

#[test]
fn listen_in_speaks_named_live_agent_updates_and_mutes_without_stopping_the_run() {
    let mut window = open();
    window.panel.toggle_listen_in();
    assert!(window.panel.listen_in_active());
    window.run("open settings");
    window.asking(1);
    assert_eq!(window.panel.stop_button(), Some(true));

    window.tell(Progress::AgentUpdate {
        identity: "RJ Desktop Tower".into(),
        text: "waiting for local approval".into(),
    });
    assert_eq!(
        window.desktop.spoken.borrow().last().unwrap(),
        "RJ Desktop Tower: waiting for local approval"
    );
    assert!(
        window
            .list()
            .iter()
            .any(|line| line.contains("RJ Desktop Tower · waiting for local approval"))
    );

    window.tell(Progress::AgentMessage {
        id: "00000000000000000000000000000001".into(),
        identity: "Muse Code / Reviewer".into(),
        text: "The local speech queue preserves each public message.".into(),
    });
    assert_eq!(
        window.desktop.spoken.borrow().last().unwrap(),
        "Muse Code / Reviewer: The local speech queue preserves each public message."
    );
    assert!(window.list().iter().any(|line| line.contains("Muse Code / Reviewer:")));

    let spoken = window.desktop.spoken.borrow().len();
    window.panel.toggle_mute();
    assert!(window.panel.listen_in_muted());
    window.tell(Progress::AgentUpdate {
        identity: "RJ Air".into(),
        text: "working on turn 2".into(),
    });
    window.tell(Progress::AgentMessage {
        id: "00000000000000000000000000000002".into(),
        identity: "Claude Code".into(),
        text: "This message stays visible while audio is muted.".into(),
    });
    assert_eq!(window.desktop.spoken.borrow().len(), spoken);
    assert!(
        window
            .list()
            .iter()
            .any(|line| line.contains("This message stays visible while audio is muted."))
    );
    assert_eq!(window.panel.stop_button(), Some(true));

    window.panel.toggle_mute();
    assert!(!window.panel.listen_in_muted());
    assert_eq!(window.desktop.spoken.borrow().last().unwrap(), "OpenDive: listen-in audio resumed");
    window.finish(Ending::Done { summary: "Done".into() });
    window.panel.toggle_listen_in();
    assert!(!window.panel.listen_in_active());
}

#[test]
fn speech_speed_presets_match_the_listen_in_choices() {
    assert_eq!(SpeechSpeed::Normal.multiplier(), 1.0);
    assert_eq!(SpeechSpeed::Fast.multiplier(), 1.5);
    assert_eq!(SpeechSpeed::Double.multiplier(), 2.0);
}

#[test]
fn voice_can_change_spoken_speed_without_submitting_a_desktop_goal() {
    let mut window = open();

    window.say("Set speech speed to 2x.");
    assert_eq!(window.desktop.voice_preferences.borrow().speech_speed, SpeechSpeed::Double);
    assert_eq!(window.desktop.spoken.borrow().last().unwrap(), "Speech speed set to 2×.");

    window.say("Set spoken speed to 1.5x.");
    assert_eq!(window.desktop.voice_preferences.borrow().speech_speed, SpeechSpeed::Fast);
    window.say("Set speech speed to normal.");
    assert_eq!(window.desktop.voice_preferences.borrow().speech_speed, SpeechSpeed::Normal);
    assert!(window.sent("send").is_empty());
}

#[test]
fn hands_free_commands_control_listen_in_without_submitting_a_desktop_goal() {
    let mut window = open();

    window.say("Start listen in.");
    assert!(window.panel.listen_in_active());
    window.say("Mute listen in.");
    assert!(window.panel.listen_in_muted());
    window.say("Unmute listen in.");
    assert!(!window.panel.listen_in_muted());
    window.say("Stop listen in.");
    assert!(!window.panel.listen_in_active());
    assert!(window.sent("send").is_empty());
}

#[test]
fn voice_can_start_a_topic_roundtable_without_sending_it_as_a_desktop_goal() {
    let mut window = open();

    window.say("Start roundtable about OpenDive latency and agent parity.");

    assert!(window.panel.listen_in_active());
    assert!(window.list().iter().any(|line| line.contains("OpenDive latency and agent parity")));
    assert!(window.sent("send").is_empty());
    window.say("Stop listen in.");
    assert!(!window.panel.listen_in_active());
}

#[test]
fn voice_can_start_a_six_reply_debate_at_double_speed_in_one_command() {
    let mut window = open();

    window.say("Start agent debate about OpenDive parity for six rounds at 2x speed.");

    assert!(window.panel.listen_in_active());
    assert_eq!(window.desktop.voice_preferences.borrow().speech_speed, SpeechSpeed::Double);
    assert!(
        window
            .list()
            .iter()
            .any(|line| line.contains("OpenDive parity · 6 replies per participant"))
    );
    assert!(window.sent("send").is_empty());

    window.say("Stop listen in.");
    assert!(!window.panel.listen_in_active());
}

#[test]
fn next_phrase_is_note_text_even_when_it_sounds_like_a_command() {
    let mut window = open();
    window.say("Take a note.");
    assert!(window.sent("send").is_empty());
    window.say("Open Calculator.");
    assert_eq!(window.sent("send"), strings(&["send Take a note: Open Calculator."]));
}

#[test]
fn cancelling_a_note_returns_to_normal_hands_free_commands() {
    let mut window = open();
    window.say("Make a note!");
    window.say("Cancel.");
    window.say("Open Calculator.");
    assert_eq!(window.sent("send"), strings(&["send Open Calculator."]));
}

#[test]
fn hands_free_note_append_is_sent_as_a_single_explicit_local_command() {
    let mut window = open();

    window.say("Add to my latest note: call Zoë at 3.");

    assert_eq!(window.sent("send"), strings(&["send Add to my latest note: call Zoë at 3."]));
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn hands_free_note_append_can_be_given_in_two_phrases() {
    let mut window = open();

    window.say("Add to my latest note.");
    assert!(window.sent("send").is_empty());
    assert_eq!(window.list().last().unwrap(), "What should I add to your latest note?");

    window.say("Call Zoë at 3.");

    assert_eq!(window.sent("send"), strings(&["send Add to my latest note: Call Zoë at 3."]));
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn stop_cancels_once_even_before_the_first_model_turn() {
    let mut window = open();
    window.run("open settings");
    window.say("Please, stop!");
    window.say("Stop.");
    assert_eq!(window.sent("stop"), strings(&["stop"]));
    assert!(window.sent("steer").is_empty());
    window.finish(Ending::Stopped);
    window.say("Stop.");
    assert_eq!(window.sent("send"), strings(&["send open settings"]));
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn spoken_stop_during_approval_cannot_be_followed_by_consent() {
    let mut window = open();
    window.run("send message");
    window.asking(1);
    window.tell(Progress::Approval {
        id: 9,
        question: "Send?".to_owned(),
    });
    window.say("Cancel!");
    window.say("Yes");
    window.type_line("yes");
    window.panel.submit();
    assert!(!window.panel.can_send());
    assert_eq!(window.sent("stop"), strings(&["stop"]));
    assert!(window.sent("approve").is_empty());
    assert!(window.sent("steer").is_empty());
    assert_eq!(window.panel.answer(), None);
}

#[test]
fn playback_interrupt_can_only_stop_and_longer_directions_still_steer() {
    let mut window = open();
    window.run("open settings");
    window.asking(1);
    window.say("stop scrolling and read the title");
    assert_eq!(window.sent("steer"), strings(&["steer stop scrolling and read the title"]));
    window.tell(Progress::VoiceStop);
    assert_eq!(window.sent("stop"), strings(&["stop"]));
    assert_eq!(window.panel.stop_button(), Some(false));
}

#[test]
fn microphone_check_keeps_listening_and_does_not_swallow_commands() {
    let mut window = open();
    window.say("Testing, testing, can you hear me?");
    assert!(window.sent("send").is_empty());
    assert_eq!(window.list()[1], "I heard you. Your microphone is working.");
    assert_eq!(window.panel.voice(), Voice::Listening);
    window.say("Can you hear me? Open notes.");
    assert_eq!(window.sent("send"), strings(&["send Can you hear me? Open notes."]));
}

#[test]
fn no_microphone_callbacks_explain_that_the_selected_input_is_not_delivering_audio() {
    let mut window = open();

    window.tell(Progress::NoSound {
        callbacks: 0,
        nonzero_values: 0,
    });

    assert!(window.note().contains("No microphone audio has arrived for 5 seconds"));
    assert!(window.note().contains("selected microphone is awake and connected"));
    assert!(!window.note().to_lowercase().contains("privacy"));
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn silent_microphone_callbacks_do_not_blame_privacy_settings() {
    let mut window = open();

    window.tell(Progress::NoSound {
        callbacks: 20,
        nonzero_values: 0,
    });

    assert!(window.note().contains("The selected microphone is delivering silence"));
    assert!(window.note().contains("check the headset mute"));
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn listens_as_soon_as_it_opens_with_nothing_held() {
    let window = open();

    assert_eq!(heard(&window), strings(&["listen"]));
    assert_eq!(window.panel.voice(), Voice::Listening);
    assert_eq!(
        window.note(),
        format!("Listening for speech. In OpenDive, press M when you are not typing to mute. {DRY_RUN}")
    );
}

#[test]
fn sends_what_was_said_as_a_goal_with_nothing_pressed_and_goes_on_listening() {
    let mut window = open();

    window.say("turn on dark mode");

    assert_eq!(window.sent("send"), strings(&["send turn on dark mode"]));
    assert_eq!(window.line(), "");
    assert_eq!(heard(&window), strings(&["listen"]));
    assert_eq!(window.panel.voice(), Voice::Listening);

    window.asking(1);
    assert_eq!(window.list()[0], "turn on dark mode");
    assert_eq!(
        window.note(),
        "Listening for speech. In OpenDive, press M when you are not typing to mute. Press Esc to stop."
    );
}

#[test]
fn leaves_alone_what_is_being_written_when_a_goal_is_said() {
    let mut window = open();
    window.type_line("click 1 2");

    window.say("turn on dark mode");
    window.asking(1);

    assert_eq!(window.sent("send"), strings(&["send turn on dark mode"]));
    assert_eq!(window.line(), "click 1 2");
}

#[test]
fn says_while_the_words_are_being_written_down() {
    let mut window = open();

    window.tell(Progress::Writing);

    assert_eq!(
        window.note(),
        "Writing down what you said. In OpenDive, press M when you are not typing to mute."
    );
    assert_eq!(window.panel.voice(), Voice::Writing);
}

#[test]
fn says_what_is_said_to_the_goal_being_worked_on_as_an_answer_too() {
    let desktop = FakeDesktop::default();
    desktop.current.set(Mode::Drive);
    let mut window = start(desktop);
    window.say("delete the old file");
    window.asking(1);
    window.tell(Progress::Step(step("ask \"Delete it for good?\"", true)));
    assert_eq!(window.panel.answer(), Some(Answer::Question));

    window.say("yes");

    assert_eq!(window.sent("steer"), strings(&["steer yes"]));
    assert_eq!(window.sent("send"), strings(&["send delete the old file"]));
    assert_eq!(window.list().last().unwrap(), "yes");
    assert_eq!(window.panel.answer(), None);
}

#[test]
fn writes_the_words_in_the_box_when_the_goal_ended_in_that_moment() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);
    // The goal has ended on the other side, and the panel has not been told yet.
    window.desktop.end_quietly();

    window.say("use the menu instead");

    assert_eq!(window.sent("steer"), strings(&["steer use the menu instead"]));
    assert_eq!(window.line(), "use the menu instead");
}

#[test]
fn writes_the_words_in_the_box_while_the_model_has_not_been_asked_about_a_goal_yet() {
    let mut window = open();
    window.run("open the settings");

    window.say("and the display page");

    assert_eq!(window.sent("send"), strings(&["send open the settings"]));
    assert!(window.sent("steer").is_empty());
    assert_eq!(window.line(), "open the settings and the display page");
}

#[test]
fn writes_the_words_in_the_box_while_the_settings_are_open() {
    let mut window = open();
    window.panel.press_settings();

    window.say("turn on dark mode");

    assert!(window.sent("send").is_empty());
    assert_eq!(window.line(), "turn on dark mode");
}

#[test]
fn explains_an_empty_transcript_and_keeps_hands_free_listening_open() {
    let mut window = open();
    let spoken_before = window.desktop.spoken.borrow().len();

    window.say("");
    window.say("");

    assert!(window.sent("send").is_empty());
    assert_eq!(window.note(), "I heard audio, but didn't catch any words. I'm still listening.");
    assert_eq!(window.panel.voice(), Voice::Listening);
    assert_eq!(window.desktop.spoken.borrow().len(), spoken_before + 1);
    assert_eq!(
        window.desktop.spoken.borrow().last().unwrap(),
        "I heard audio, but didn't catch any words. I'm still listening."
    );

    window.press_talk();

    assert_eq!(window.panel.voice(), Voice::Off);
    assert!(window.note().starts_with("Microphone muted."));
}

#[test]
fn recognized_words_clear_and_rearm_empty_transcript_feedback() {
    let mut window = open();

    window.say("");
    assert!(window.note().contains("didn't catch any words"));

    window.say("Mic check.");
    assert!(!window.note().contains("didn't catch any words"));

    window.say("");
    assert!(window.note().contains("didn't catch any words"));
    assert!(window.sent("send").is_empty());
}

#[test]
fn stops_listening_from_the_next_press_and_does_nothing_with_what_comes_after() {
    let mut window = open();

    window.press_talk();
    // What was being written down when it was closed.
    window.say("turn on dark mode");

    assert_eq!(heard(&window), strings(&["listen", "stopListening"]));
    assert_eq!(window.panel.voice(), Voice::Off);
    assert!(window.sent("send").is_empty());
    assert_eq!(
        window.note(),
        format!("Microphone muted. In OpenDive, press M when you are not typing to listen. {DRY_RUN}")
    );
}

#[test]
fn says_at_once_why_the_microphone_could_not_be_opened() {
    let desktop = FakeDesktop::default();
    *desktop.no_microphone.borrow_mut() = "No microphone was found.".to_owned();
    let mut window = start(desktop);

    assert_eq!(window.note(), "No microphone was found.");
    assert!(window.alert());
    assert_eq!(window.panel.voice(), Voice::Off);

    // The next press tries again: there is nothing open to close.
    window.press_talk();
    assert_eq!(heard(&window), strings(&["listen", "listen"]));
}

// When the voice file is not on this computer.

#[test]
fn asks_before_anything_is_downloaded_and_keeps_the_microphone_closed() {
    let mut window = start(without_voice());

    assert_eq!(window.panel.offer(), Some(Offer::Asked));
    assert_eq!(window.panel.voice(), Voice::Off);
    assert_eq!(
        window.note(),
        format!("Microphone muted. In OpenDive, press M when you are not typing to listen. {DRY_RUN}")
    );
    assert!(window.sent("getVoice").is_empty());

    window.panel.leave_voice();

    assert_eq!(window.panel.offer(), None);
    assert!(window.sent("getVoice").is_empty());
}

#[test]
fn shows_how_far_the_download_is_and_does_not_open_the_microphone_by_itself_after_it() {
    let mut window = start(without_voice());
    window.press_talk();

    window.panel.get_voice();
    window.tell(Progress::Fetching(42));

    assert_eq!(window.panel.offer(), Some(Offer::Fetching(42)));
    // The microphone has nothing to do until it is here.
    window.press_talk();
    assert_eq!(heard(&window), strings(&["listen", "listen"]));

    window.desktop.voice_came();
    window.settle();

    assert_eq!(window.panel.offer(), None);
    assert_eq!(window.list(), strings(&[VOICE_READY]));
    assert_eq!(heard(&window), strings(&["listen", "listen"]));

    window.press_talk();
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn is_gone_as_soon_as_it_is_cancelled_and_can_be_started_again() {
    let mut window = start(without_voice());
    window.press_talk();
    window.panel.get_voice();

    window.panel.cancel_voice();

    assert_eq!(window.sent("cancelVoice"), strings(&["cancelVoice"]));
    assert_eq!(window.panel.offer(), None);
    window.desktop.voice_failed("The voice download did not finish: no connection");
    window.settle();
    assert_eq!(
        window.note(),
        format!("Microphone muted. In OpenDive, press M when you are not typing to listen. {DRY_RUN}")
    );
    assert!(window.list().is_empty());

    window.press_talk();
    window.panel.get_voice();
    assert_eq!(window.panel.offer(), Some(Offer::Fetching(0)));
}

#[test]
fn says_why_the_download_did_not_finish() {
    let mut window = start(without_voice());
    window.press_talk();
    window.panel.get_voice();

    window.desktop.voice_failed("The voice download did not finish: no connection");
    window.settle();

    assert_eq!(window.panel.offer(), None);
    assert_eq!(window.note(), "The voice download did not finish: no connection");
}

#[test]
fn leaves_the_box_to_be_written_in_while_it_downloads() {
    let mut window = start(without_voice());
    window.press_talk();
    window.panel.get_voice();

    window.run("turn on dark mode");

    assert_eq!(window.sent("send"), strings(&["send turn on dark mode"]));
}

#[test]
fn shows_why_the_words_could_not_be_written_down_and_goes_on_listening() {
    let mut window = open();
    window.tell(Progress::Writing);

    window.tell(Progress::Unheard("The model could not be reached: timeout".to_owned()));

    assert_eq!(window.note(), "The model could not be reached: timeout");
    assert_eq!(window.panel.voice(), Voice::Listening);
    assert!(window.sent("send").is_empty());
}

#[test]
fn ctrl_space_toggles_listening_from_the_first_press_until_the_next() {
    let mut window = open();

    window.key_down(&ctrl_space());
    // A key that is held says so again and again.
    window.key_down(&KeyPress {
        repeat: true,
        ..ctrl_space()
    });
    assert_eq!(heard(&window), strings(&["listen", "stopListening"]));
    assert_eq!(window.panel.voice(), Voice::Off);

    window.key_down(&ctrl_space());

    assert_eq!(heard(&window), strings(&["listen", "stopListening", "listen"]));
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn leaves_space_alone_when_ctrl_is_not_held_or_when_another_key_is_held_with_it() {
    let mut window = open();

    window.key_down(&KeyPress {
        ctrl: false,
        ..ctrl_space()
    });
    window.key_down(&KeyPress {
        shift: true,
        ..ctrl_space()
    });
    window.key_down(&KeyPress {
        meta: true,
        ..ctrl_space()
    });

    assert_eq!(heard(&window), strings(&["listen"]));
}

#[test]
fn does_not_listen_to_the_microphone_key_while_the_model_settings_are_open() {
    let mut window = open();
    window.press_model();
    let before = window.sent("listen").len();

    window.key_down(&ctrl_space());

    assert_eq!(window.sent("listen").len(), before);
}

#[test]
fn says_a_yes_heard_while_nothing_waits_on_it_to_the_goal() {
    let mut window = open();
    window.run("open the settings");
    window.asking(1);

    window.say("okay!");

    assert_eq!(window.sent("steer"), strings(&["steer okay!"]));
    window.finish(Ending::Shown);
    assert_eq!(
        window.note(),
        format!("Listening for speech. In OpenDive, press M when you are not typing to mute. {DRY_RUN}")
    );
}

// The microphone opens a moment after the press, so a second press may come first.

#[test]
fn a_microphone_restarted_before_it_opened_listens_as_soon_as_it_opens() {
    // The microphone now opens with the panel, so the close-before-it-opened race of the
    // press-to-talk flow cannot be set up in this harness; what remains is that a close and
    // reopen before the answer settles still ends up listening exactly once.
    let mut window = open();

    window.panel.press_talk();
    window.panel.press_talk();
    window.settle();

    assert_eq!(heard(&window), strings(&["listen", "stopListening", "listen"]));
    assert_eq!(window.panel.voice(), Voice::Listening);
}

#[test]
fn a_refusal_that_comes_after_the_microphone_was_closed_says_nothing() {
    let desktop = FakeDesktop::default();
    *desktop.no_microphone.borrow_mut() = "No microphone was found.".to_owned();
    let mut window = start(desktop);

    window.panel.press_talk();
    window.panel.press_talk();
    window.settle();

    assert_eq!(heard(&window), strings(&["listen", "listen", "stopListening"]));
    assert_eq!(
        window.note(),
        format!("Microphone muted. In OpenDive, press M when you are not typing to listen. {DRY_RUN}")
    );
    assert!(!window.alert());
}
