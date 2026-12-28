use opendive_core::{Ask, Display, Frame, Model, ModelError, Point, Scale, Size, Stop, TextModel, Turn};
use opendive_model::fakes::FakeTransport;
use opendive_model::{ChatModel, Config, HttpTransport, Transport};

mod common;

fn config() -> Config {
    let vars = [("OPENAI_API_KEY", "sk-test"), ("OPENDIVE_MODEL", "test-model")];
    Config::from_env(|name| vars.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned())).unwrap()
}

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

/// Asks once, with one earlier turn behind it.
fn ask(transport: &FakeTransport) -> Result<String, ModelError> {
    let past = [Turn {
        reply: "click 3 4".into(),
        results: vec!["click 3 4 (carried out)".into()],
        said: vec![],
    }];
    ChatModel::new(config(), transport.clone()).next(&Ask {
        goal: "open the settings",
        picture: &picture(),
        camera: None,
        controls: "#3 button \"Save\" 10 20\n",
        past: &past,
    })
}

const REPLY: &str = r#"{"choices":[{"message":{"role":"assistant","content":"click 10 20"}}]}"#;

#[test]
fn the_question_goes_to_the_chat_address_with_the_key() {
    let transport = FakeTransport::answering(200, REPLY);

    ask(&transport).unwrap();

    let posted = transport.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].url, "https://api.openai.com/v1/chat/completions");
    assert_eq!(posted[0].key.as_deref(), Some("sk-test"));
    assert_eq!(posted[0].body["model"], "test-model");
}

#[test]
fn text_conversation_uses_only_public_text_and_can_be_stopped() {
    let reply = r#"{"choices":[{"message":{"content":"The node-local model should speak under its own name."}}]}"#;
    let transport = FakeTransport::answering(200, reply);
    let mut model = ChatModel::new(config(), transport.clone());
    let stop = Stop::default();

    assert_eq!(
        model
            .answer_text("public-participant rules", "Topic and public transcript", &stop)
            .unwrap(),
        "The node-local model should speak under its own name."
    );
    let request = &transport.posted()[0].body;
    assert_eq!(request["messages"][0]["content"], "public-participant rules");
    assert_eq!(request["messages"][1]["content"], "Topic and public transcript");
    assert!(request.get("tools").is_none());
    assert!(request.to_string().find("image").is_none());

    let stopped_transport = FakeTransport::answering(200, reply);
    let mut model = ChatModel::new(config(), stopped_transport.clone());
    let stopped = Stop::default();
    stopped.ask();
    assert_eq!(model.answer_text("system", "prompt", &stopped), Err(ModelError::Stopped));
    assert!(stopped_transport.posted().is_empty());
}

#[test]
fn opted_in_listen_in_answer_sends_the_camera_still_only_with_that_request() {
    let reply = r#"{"choices":[{"message":{"content":"I can see the user-facing setup."}}]}"#;
    let transport = FakeTransport::answering(200, reply);
    let mut model = ChatModel::new(config(), transport.clone());
    let camera = common::camera_frame();

    assert_eq!(
        model
            .answer_text_with_camera("public room rules", "Topic and public transcript", Some(&camera), &Stop::default())
            .unwrap(),
        "I can see the user-facing setup."
    );
    let request = &transport.posted()[0].body;
    let content = request["messages"][1]["content"].as_array().unwrap();
    assert_eq!(content[0]["text"], "Topic and public transcript");
    assert!(content[1]["text"].as_str().unwrap().contains("latest still"));
    assert!(
        content[2]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,/9j/")
    );
    assert!(request.to_string().find("private").is_none());
}

#[test]
fn the_instructions_are_sent_for_the_size_of_the_picture() {
    let transport = FakeTransport::answering(200, REPLY);

    ask(&transport).unwrap();

    let system = &transport.posted()[0].body["messages"][0];
    assert_eq!(system["role"], "system");
    assert!(system["content"].as_str().unwrap().contains("64×36 pixels"));
}

#[test]
fn the_goal_and_the_earlier_turns_are_sent_with_the_picture() {
    let transport = FakeTransport::answering(200, REPLY);

    ask(&transport).unwrap();

    let user = &transport.posted()[0].body["messages"][1];
    assert_eq!(user["role"], "user");
    let text = user["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Goal: open the settings"));
    assert!(text.contains("click 3 4 (carried out)"));
    assert!(text.contains("#3 button \"Save\" 10 20"));
    let picture = user["content"][1]["image_url"]["url"].as_str().unwrap();
    // "/9j/" is how every JPEG starts once it is written in base64.
    assert!(picture.starts_with("data:image/jpeg;base64,/9j/"), "{}", &picture[..40]);
}

#[test]
fn an_explicitly_shared_camera_still_is_sent_after_the_desktop_screen() {
    let transport = FakeTransport::answering(200, REPLY);
    let camera = common::camera_frame();
    let request = Ask {
        goal: "check the user-facing setup",
        picture: &picture(),
        camera: Some(&camera),
        controls: "",
        past: &[],
    };
    ChatModel::new(config(), transport.clone()).next(&request).unwrap();

    let content = &transport.posted()[0].body["messages"][1]["content"];
    assert_eq!(content[1]["type"], "image_url");
    assert!(content[2]["text"].as_str().unwrap().contains("live camera still"));
    assert_eq!(content[3]["type"], "image_url");
    assert!(
        content[3]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,/9j/")
    );
}

#[test]
fn fast_screen_mode_sends_low_detail_for_a_768_pixel_frame() {
    use opendive_model::VisionMode;

    let mut config = config();
    config.vision_mode = VisionMode::Fast;
    let transport = FakeTransport::answering(200, REPLY);
    let mut model = ChatModel::new(config, transport.clone());
    let size = Size::new(1024, 576);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let source = Frame::new(display, size, vec![128; 4 * 1024 * 576]).unwrap();
    let picture = source.fit_width(768);
    let ask = Ask {
        goal: "open settings",
        picture: &picture,
        camera: None,
        controls: "",
        past: &[],
    };

    model.next(&ask).unwrap();

    let image = &transport.posted()[0].body["messages"][1]["content"][1]["image_url"];
    assert_eq!(image["detail"], "low");
    assert_eq!(model.frame_width(), 768);
}

#[test]
fn the_reply_is_the_text_of_the_first_choice() {
    assert_eq!(ask(&FakeTransport::answering(200, REPLY)).unwrap(), "click 10 20");
}

#[test]
fn a_reply_written_in_parts_is_joined() {
    let parts = r#"{"choices":[{"message":{"content":[{"type":"text","text":"click 1 2"},{"type":"text","text":"wait 100"}]}}]}"#;

    assert_eq!(ask(&FakeTransport::answering(200, parts)).unwrap(), "click 1 2\nwait 100");
}

#[test]
fn a_refusal_carries_the_servers_own_message() {
    let refused = r#"{"error":{"message":"Incorrect API key provided.","type":"invalid_request_error"}}"#;

    let error = ask(&FakeTransport::answering(401, refused)).unwrap_err();

    assert_eq!(
        error.to_string(),
        "The model rejected the request (401): Incorrect API key provided."
    );
}

#[test]
fn empty_gateway_errors_report_an_unreachable_service() {
    for status in 502..=504 {
        let error = ask(&FakeTransport::answering(status, "  ")).unwrap_err();
        assert!(matches!(error, ModelError::Unreachable(message) if message.contains(&status.to_string())));
    }
}

#[test]
fn a_refusal_that_is_not_json_is_quoted() {
    let error = ask(&FakeTransport::answering(502, "<html>Bad Gateway</html>")).unwrap_err();

    assert_eq!(error.to_string(), "The model rejected the request (502): <html>Bad Gateway</html>");
}

#[test]
fn an_error_inside_a_successful_answer_is_still_a_refusal() {
    let error = ask(&FakeTransport::answering(
        200,
        r#"{"error":{"message":"The model is overloaded."}}"#,
    ))
    .unwrap_err();

    assert_eq!(error.to_string(), "The model rejected the request (200): The model is overloaded.");
}

#[test]
fn no_connection_is_reported_as_unreachable() {
    let error = ask(&FakeTransport::failing("the connection was refused")).unwrap_err();

    assert_eq!(error, ModelError::Unreachable("the connection was refused".into()));
}

#[test]
fn an_answer_with_no_reply_in_it_cannot_be_read() {
    let error = ask(&FakeTransport::answering(200, r#"{"choices":[]}"#)).unwrap_err();

    assert_eq!(error.to_string(), "The model's answer could not be read: {\"choices\":[]}");
}

#[test]
fn an_empty_answer_is_named_as_empty() {
    let error = ask(&FakeTransport::answering(200, "  ")).unwrap_err();

    assert_eq!(error.to_string(), "The model's answer could not be read: the answer was empty");
}

#[test]
fn a_long_answer_is_cut_short_in_the_error() {
    let long = "x".repeat(1000);

    let error = ask(&FakeTransport::answering(500, &long)).unwrap_err().to_string();

    assert!(error.ends_with('…'));
    assert!(error.chars().count() < 400, "{}", error.chars().count());
}

#[test]
fn a_reply_with_nothing_in_it_is_empty_and_not_unreadable() {
    for message in [r#"{"content":""}"#, r#"{"content":null,"reasoning_content":"Let me think"}"#, "{}"] {
        let answer = format!(r#"{{"choices":[{{"message":{message}}}]}}"#);
        assert_eq!(ask(&FakeTransport::answering(200, &answer)).unwrap(), "", "{message}");
    }
}

#[test]
fn a_model_that_cannot_read_pictures_is_named_as_that() {
    for words in [
        "image input is not supported - hint: if this is unexpected, you may need to provide the mmproj",
        "Model does not support images. Please use a model that does.",
        "No endpoints found that support image input",
        "local-model is not a multimodal model",
        "At most 0 image(s) may be provided in one prompt.",
    ] {
        let error = ask(&FakeTransport::answering(400, &format!(r#"{{"error":{{"message":"{words}"}}}}"#))).unwrap_err();
        assert_eq!(error, ModelError::Sightless(words.into()));
    }
}

#[test]
fn another_refusal_about_a_picture_is_not_taken_for_that() {
    let error = ask(&FakeTransport::answering(400, r#"{"error":"The image is too large."}"#)).unwrap_err();

    assert!(matches!(error, ModelError::Refused { .. }));
}

#[test]
fn a_server_that_is_not_running_is_named_by_its_address() {
    // A port that was free a moment ago: nothing listens there, and nothing is sent anywhere else.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let server = format!("http://127.0.0.1:{port}");

    let reason = HttpTransport::default().get(&format!("{server}/v1/models")).unwrap_err();

    assert_eq!(reason, format!("nothing is running at {server}."));
}

/// The server only closes after the caller returns. A blocked client cannot accidentally
/// pass because of an EOF, a timeout or the arrival of another token.
fn cancel_stalled_http(send_delta: bool) {
    use std::cell::Cell;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = config();
    config.url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    let (sent, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut input = BufReader::new(&socket);
        let mut length = None;
        for line in input.by_ref().lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        input.read_exact(&mut vec![0; length.unwrap()]).unwrap();
        if send_delta {
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
                .unwrap();
            socket
                .write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"click 10\"}}]}\n\n")
                .unwrap();
        }
        sent.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
    });

    let ask = Ask {
        goal: "open settings",
        picture: &picture(),
        camera: None,
        controls: "",
        past: &[],
    };
    let mut model = ChatModel::over_http(config);
    let caller = std::thread::current().id();
    let saw_delta = Cell::new(false);
    let mut stalled = false;
    let mut polls = 0;
    let result = model.next_stream_until(
        &ask,
        &mut |text| {
            assert_eq!(std::thread::current().id(), caller);
            assert_eq!(text, "click 10");
            saw_delta.set(true);
        },
        &mut || {
            assert_eq!(std::thread::current().id(), caller);
            stalled |= waiting.try_recv().is_ok();
            if stalled && saw_delta.get() == send_delta {
                polls += 1;
            }
            polls == 3
        },
    );
    release.send(()).unwrap();
    server.join().unwrap();
    assert_eq!(result, Err(ModelError::Stopped));
    assert_eq!(saw_delta.get(), send_delta);
}

#[test]
fn cancels_while_waiting_for_http_headers() {
    cancel_stalled_http(false);
}

#[test]
fn cancels_between_http_chunks_without_returning_a_partial_command() {
    cancel_stalled_http(true);
}

#[test]
fn gemini_is_asked_for_places_from_0_to_1000_whoever_serves_it() {
    let asked = |name: &str| {
        let transport = FakeTransport::answering(200, REPLY);
        let mut config = config();
        config.model = name.to_owned();
        let mut model = ChatModel::new(config, transport.clone());
        let ask = Ask {
            goal: "open the settings",
            picture: &picture(),
            camera: None,
            controls: "",
            past: &[],
        };
        model.next(&ask).unwrap();
        let told = transport.posted()[0].body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("0 to 1000");
        (model.scale(), told)
    };

    for name in ["google/gemini-3.6-flash", "gemini-4-hydrogen", "models/Gemini-4-Carbon"] {
        assert_eq!(asked(name), (Scale::Thousandths, true), "{name}");
    }
    for name in ["openai/gpt-6.2-sol", "anthropic/claude-opus-5.5"] {
        assert_eq!(asked(name), (Scale::Pixels, false), "{name}");
    }
}
