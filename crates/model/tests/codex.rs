use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use opendive_core::{Ask, Display, Frame, Model, ModelError, Point, Size, Stop, TextModel, Turn};
use opendive_model::CodexModel;
use opendive_model::codex::{LOCKED, Offered, Process, State, Wire, find_in, state_of};
use opendive_model::fakes::FakeCodex;
use serde_json::json;

mod common;

/// A small grey picture of a small screen.
fn picture() -> Frame {
    let size = Size::new(64, 36);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap()
}

fn model(codex: &FakeCodex, name: Option<&str>) -> CodexModel<FakeCodex> {
    let codex = codex.clone();
    CodexModel::new(name.map(str::to_owned), move || Ok(codex.clone()))
}

/// Asks once, with one earlier turn behind it.
fn ask(model: &mut CodexModel<FakeCodex>) -> Result<String, ModelError> {
    let past = [Turn {
        reply: "click 3 4".into(),
        results: vec!["click 3 4 (carried out)".into()],
        said: vec![],
    }];
    model.next(&Ask {
        goal: "open the settings",
        picture: &picture(),
        camera: None,
        controls: "#3 button \"Save\" 10 20\n",
        past: &past,
    })
}

#[test]
fn the_reply_is_what_codex_wrote() {
    let codex = FakeCodex::replying("click 10 20\nwait 100");

    assert_eq!(ask(&mut model(&codex, None)).unwrap(), "click 10 20\nwait 100");
}

#[test]
fn text_conversation_sends_only_public_text_with_all_codex_tools_disabled() {
    let codex = FakeCodex::replying("A concise public answer.");
    let mut model = model(&codex, None);

    assert_eq!(
        model
            .answer_text("public participant rules", "Topic and public transcript", &Stop::default())
            .unwrap(),
        "A concise public answer."
    );
    let thread = &codex.asked("thread/start")[0];
    assert_eq!(thread["baseInstructions"], "public participant rules");
    assert_eq!(thread["environments"], json!([]));
    assert_eq!(thread["sandbox"], "read-only");
    assert_eq!(thread["approvalPolicy"], "never");
    assert_eq!(thread["config"]["mcp_servers"]["files"]["enabled"], false);
    let input = &codex.asked("turn/start")[0]["input"];
    assert_eq!(input.as_array().unwrap().len(), 1);
    assert_eq!(input[0]["text"], "Topic and public transcript");
    assert!(input.to_string().find("image").is_none());
}

#[test]
fn opted_in_listen_in_answer_sends_a_camera_still_to_codex_without_tools() {
    let codex = FakeCodex::replying("The camera view can help the discussion.");
    let mut model = model(&codex, None);
    let camera = common::camera_frame();

    assert_eq!(
        model
            .answer_text_with_camera(
                "public participant rules",
                "Topic and public transcript",
                Some(&camera),
                &Stop::default()
            )
            .unwrap(),
        "The camera view can help the discussion."
    );
    let thread = &codex.asked("thread/start")[0];
    assert_eq!(thread["environments"], json!([]));
    let input = &codex.asked("turn/start")[0]["input"];
    assert_eq!(input.as_array().unwrap().len(), 3);
    assert_eq!(input[0]["text"], "Topic and public transcript");
    assert!(input[1]["text"].as_str().unwrap().contains("latest still"));
    assert!(input[2]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,/9j/"));
}

#[test]
fn the_instructions_the_goal_and_the_picture_are_sent() {
    let codex = FakeCodex::replying("click 10 20");

    ask(&mut model(&codex, None)).unwrap();

    let thread = &codex.asked("thread/start")[0];
    assert!(thread["baseInstructions"].as_str().unwrap().contains("64×36 pixels"));
    let turn = &codex.asked("turn/start")[0];
    let text = turn["input"][0]["text"].as_str().unwrap();
    assert!(text.contains("Goal: open the settings"));
    assert!(text.contains("click 3 4 (carried out)"));
    assert!(text.contains("#3 button \"Save\" 10 20"));
    let picture = turn["input"][1]["url"].as_str().unwrap();
    assert!(picture.starts_with("data:image/jpeg;base64,/9j/"), "{}", &picture[..40]);
}

#[test]
fn an_explicitly_shared_camera_still_is_sent_in_the_ephemeral_turn() {
    let codex = FakeCodex::replying("wait 100");
    let mut model = model(&codex, None);
    let screen = picture();
    let camera = common::camera_frame();

    model
        .next(&Ask {
            goal: "check the user-facing setup",
            picture: &screen,
            camera: Some(&camera),
            controls: "",
            past: &[],
        })
        .unwrap();

    let input = &codex.asked("turn/start")[0]["input"];
    assert_eq!(input.as_array().unwrap().len(), 4);
    assert!(input[2]["text"].as_str().unwrap().contains("live camera still"));
    assert!(input[3]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,/9j/"));
}

#[test]
fn codex_has_nothing_to_act_with() {
    let codex = FakeCodex::replying("click 10 20");

    ask(&mut model(&codex, None)).unwrap();

    let thread = &codex.asked("thread/start")[0];
    assert_eq!(thread["environments"], json!([]));
    assert_eq!(thread["sandbox"], "read-only");
    assert_eq!(thread["approvalPolicy"], "never");
    assert_eq!(thread["ephemeral"], true);
    assert_eq!(thread["modelProvider"], "openai");
    assert_eq!(thread["config"], json!({ "mcp_servers": { "files": { "enabled": false } } }));
    for setting in ["features.shell_tool=false", "features.apps=false", "web_search=disabled"] {
        assert!(LOCKED.contains(&setting), "{setting}");
    }
}

#[test]
fn nothing_is_asked_when_the_settings_of_codex_cannot_be_read() {
    let mut codex = FakeCodex::replying("click 10 20");
    codex.config = json!({});

    assert!(ask(&mut model(&codex, None)).is_err());
    assert!(codex.asked("thread/start").is_empty());
}

#[test]
fn the_plans_usual_model_is_used_unless_one_is_named() {
    let codex = FakeCodex::replying("click 10 20");

    ask(&mut model(&codex, None)).unwrap();
    ask(&mut model(&codex, Some("small"))).unwrap();

    let threads = codex.asked("thread/start");
    assert_eq!(threads[0]["model"], "usual");
    assert_eq!(threads[1]["model"], "small");
}

#[test]
fn a_model_the_plan_does_not_offer_is_not_asked() {
    let codex = FakeCodex::replying("click 10 20");

    // The second is offered, but cannot read a picture.
    for name in ["gone", "words-only"] {
        let error = ask(&mut model(&codex, Some(name))).unwrap_err().to_string();
        assert!(error.contains(&format!("does not offer {name}")), "{error}");
    }
    assert!(codex.asked("thread/start").is_empty());
}

#[test]
fn one_codex_answers_every_turn_of_a_goal() {
    let codex = FakeCodex::replying("click 10 20");
    let mut model = model(&codex, None);

    ask(&mut model).unwrap();
    ask(&mut model).unwrap();

    assert_eq!(codex.asked("initialize").len(), 1);
    assert_eq!(codex.asked("turn/start").len(), 2);
}

#[test]
fn an_account_paid_by_use_is_never_asked() {
    for account in [json!({ "account": { "type": "apiKey" } }), json!({ "account": null })] {
        let mut codex = FakeCodex::replying("click 10 20");
        codex.account = account;

        let error = ask(&mut model(&codex, None)).unwrap_err().to_string();

        assert!(error.contains("codex login"), "{error}");
        assert!(codex.asked("thread/start").is_empty());
    }
}

#[test]
fn only_the_last_thing_written_is_the_reply() {
    let mut codex = FakeCodex::replying("click 10 20");
    let first = json!({ "item": { "type": "agentMessage", "text": "I will click the button." } });
    codex.turn.insert(0, ("item/completed", first));

    assert_eq!(ask(&mut model(&codex, None)).unwrap(), "click 10 20");
}

#[test]
fn a_turn_that_begins_to_act_is_ended() {
    let acts = [
        ("item/started", json!({ "item": { "type": "commandExecution" } })),
        ("item/started", json!({ "item": { "type": "mcpToolCall" } })),
        ("item/started", json!({ "item": { "type": "fileChange" } })),
        ("item/started", json!({ "item": { "type": "webSearch" } })),
        ("mcpServer/startupStatus/updated", json!({ "name": "files", "status": "starting" })),
    ];
    for act in acts {
        let mut codex = FakeCodex::replying("click 10 20");
        codex.turn.insert(0, act.clone());

        let error = ask(&mut model(&codex, None)).unwrap_err().to_string();

        assert!(error.contains("so it was stopped"), "{act:?}: {error}");
        assert_eq!(
            codex.asked("turn/interrupt"),
            [json!({ "threadId": "thread-1", "turnId": "turn-1" })]
        );
    }
}

#[test]
fn what_codex_asks_for_is_refused() {
    let mut codex = FakeCodex::replying("click 10 20");
    codex
        .turn
        .insert(0, ("item/commandExecution/requestApproval", json!({ "command": "dir" })));

    assert_eq!(ask(&mut model(&codex, None)).unwrap(), "click 10 20");

    let sent = codex.sent();
    let answer = sent.iter().find(|message| message["id"] == "codex-1").unwrap();
    assert!(answer.get("error").is_some() && answer.get("result").is_none(), "{answer}");
}

#[test]
fn a_stop_ends_the_turn_being_answered() {
    let stop = Stop::default();
    let mut codex = FakeCodex::replying("click 10 20");
    codex.stopping = Some(stop.clone());

    let error = ask(&mut model(&codex, None).with_stop(stop)).unwrap_err();

    assert_eq!(error, ModelError::Stopped);
}

#[test]
fn a_turn_that_failed_carries_codex_s_own_reason() {
    let reasons = [
        ("You have hit your usage limit.", "You have hit your usage limit."),
        (r#"{"detail":"That model is not supported."}"#, "That model is not supported."),
        (r#"{"error":{"message":"Overloaded."}}"#, "Overloaded."),
    ];
    for (message, shown) in reasons {
        let mut codex = FakeCodex::replying("click 10 20");
        codex.turn = vec![(
            "turn/completed",
            json!({ "turn": { "status": "failed", "error": { "message": message } } }),
        )];

        let error = ask(&mut model(&codex, None)).unwrap_err();

        assert_eq!(error.to_string(), format!("ChatGPT could not answer through Codex: {shown}"));
    }
}

#[test]
fn a_turn_with_nothing_written_cannot_be_read() {
    let mut codex = FakeCodex::replying("click 10 20");
    codex.turn.remove(0);

    let error = ask(&mut model(&codex, None)).unwrap_err();

    assert_eq!(error.to_string(), "The model's answer could not be read: the answer was empty");
}

#[test]
fn the_state_says_who_is_signed_in_and_which_models_there_are() {
    let offered = |value: &str, label: &str| Offered {
        value: value.into(),
        label: label.into(),
    };
    let mut codex = FakeCodex::replying("");
    let models = vec![offered("usual", "Usual"), offered("small", "Small")];
    assert_eq!(state_of(Ok(codex.clone())), State::Ready { models });

    codex.account = json!({ "account": { "type": "apiKey" } });
    assert_eq!(state_of(Ok(codex.clone())), State::OtherAccount);

    codex.account = json!({ "account": null });
    assert_eq!(state_of(Ok(codex.clone())), State::SignedOut);
    assert!(codex.asked("thread/start").is_empty());

    let failed = state_of::<FakeCodex>(Err("it could not be started: no".into()));
    let message = "ChatGPT could not answer through Codex: it could not be started: no".into();
    assert_eq!(failed, State::Failed { message });
}

#[test]
fn the_state_is_sent_in_the_shape_the_panel_reads() {
    let ready = serde_json::to_value(state_of(Ok(FakeCodex::replying("")))).unwrap();
    assert_eq!(ready["state"], "ready");
    assert_eq!(ready["models"][0], json!({ "value": "usual", "label": "Usual" }));
    assert_eq!(serde_json::to_value(State::SignedOut).unwrap(), json!({ "state": "signed-out" }));
}

/// An empty folder for one test.
fn folder(name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let folder = std::env::temp_dir().join(format!(
        "opendive-codex-{}-{name}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

/// A script in place of Codex, of the kind npm installs. It answers with one message, and then
/// waits until nothing more can be said to it.
fn script(folder: &Path) -> PathBuf {
    if cfg!(windows) {
        let file = folder.join("codex.cmd");
        fs::write(
            &file,
            "@echo off\r\necho not a message\r\necho {\"id\":1,\"result\":\"%1\"}\r\nmore >nul\r\n",
        )
        .unwrap();
        return file;
    }
    let file = folder.join("codex");
    fs::write(
        &file,
        "#!/bin/sh\necho not a message\necho \"{\\\"id\\\":1,\\\"result\\\":\\\"$1\\\"}\"\ncat >/dev/null\n",
    )
    .unwrap();
    #[cfg(unix)]
    fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    file
}

#[test]
fn codex_is_found_in_the_first_folder_that_has_it() {
    let (empty, full) = (folder("empty"), folder("full"));
    let file = script(&full);
    // What npm puts beside it on Windows, which Windows cannot run.
    if cfg!(windows) {
        fs::write(full.join("codex"), "#!/bin/sh").unwrap();
    }

    assert_eq!(find_in([empty.clone(), full]), Some(file));
    assert_eq!(find_in([empty, PathBuf::from("."), PathBuf::new()]), None);
}

#[test]
fn a_script_can_be_started_and_heard() {
    let mut codex = Process::start(&script(&folder("started"))).unwrap();

    let message = codex.receive(Duration::from_secs(20)).unwrap();

    assert_eq!(message, Some(json!({ "id": 1, "result": "app-server" })));
}

#[test]
fn a_codex_that_is_not_there_says_so() {
    let error = Process::start(&folder("nowhere").join("codex.exe")).err().unwrap();

    assert!(error.starts_with("it could not be started"), "{error}");
}
