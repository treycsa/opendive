use opendive_core::{Ask, Display, Frame, Model, ModelError, Point, Scale, Size, Stop, TextModel};
use opendive_model::codex::Offered;
use opendive_model::fakes::FakeTransport;
use opendive_model::ollama::{OllamaModel, State, state_of};
use opendive_model::{Answer, Transport, VisionMode};
use serde_json::json;

mod common;

fn ok(body: &str) -> Result<Answer, String> {
    Ok(Answer {
        status: 200,
        body: body.to_owned(),
    })
}

/// What is found when Ollama lists `tags`, and then shows each model asked about in turn.
fn found(tags: &str, shown: &[&str]) -> (State, FakeTransport) {
    let transport = FakeTransport::answering(200, tags);
    for body in shown {
        transport.then(ok(body));
    }
    (state_of(&transport), transport)
}

fn offered(names: &[&str]) -> State {
    let models = names
        .iter()
        .map(|name| Offered {
            value: (*name).to_owned(),
            label: (*name).to_owned(),
        })
        .collect();
    State::Ready { models }
}

const SEES: &str = r#"{"capabilities":["completion","vision"]}"#;
const BLIND: &str = r#"{"capabilities":["completion","tools"]}"#;

struct SplitStreamTransport {
    body: String,
}

impl Transport for SplitStreamTransport {
    fn post(&self, _url: &str, _key: Option<&str>, _content_type: &str, _body: &[u8]) -> Result<Answer, String> {
        Ok(Answer {
            status: 200,
            body: self.body.clone(),
        })
    }

    fn get(&self, _url: &str) -> Result<Answer, String> {
        Err("GET is not used by this test.".to_owned())
    }

    fn post_stream_ndjson_until(
        &self,
        _url: &str,
        _key: Option<&str>,
        _content_type: &str,
        _body: &[u8],
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        should_stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Answer>, String> {
        for chunk in self.body.as_bytes().chunks(7) {
            if should_stop() || !on_chunk(chunk) {
                break;
            }
        }
        Ok(Some(Answer {
            status: 200,
            body: self.body.clone(),
        }))
    }
}

#[test]
fn only_models_that_read_pictures_are_offered() {
    let tags = r#"{"models":[{"name":"words:7b"},{"name":"sees:4b"}]}"#;

    let (state, transport) = found(tags, &[BLIND, SEES]);

    assert_eq!(state, offered(&["sees:4b"]));
    let posted = transport.posted();
    assert_eq!(posted[0].url, "http://127.0.0.1:11434/api/tags");
    assert_eq!(posted[1].url, "http://127.0.0.1:11434/api/show");
    assert_eq!(posted[1].body, json!({ "model": "words:7b" }));
    assert!(posted.iter().all(|each| each.key.is_none()));
}

#[test]
fn a_model_an_older_ollama_says_nothing_about_is_offered() {
    assert_eq!(found(r#"{"models":[{"name":"old:7b"}]}"#, &["{}"]).0, offered(&["old:7b"]));
}

#[test]
fn a_model_that_runs_on_ollamas_own_servers_is_not_offered() {
    let tags = r#"{"models":[{"name":"big:cloud","remote_host":"https://ollama.com:443","remote_model":"big"}]}"#;

    let (state, transport) = found(tags, &[]);

    assert_eq!(state, State::NoModels);
    assert_eq!(transport.posted().len(), 1);
}

#[test]
fn it_says_when_ollama_is_not_running_and_when_it_has_no_model() {
    assert_eq!(state_of(&FakeTransport::failing("nothing is running there")), State::Missing);
    assert_eq!(found(r#"{"models":[]}"#, &[]).0, State::NoModels);
    assert_eq!(found(r#"{"models":[{"name":"words:7b"}]}"#, &[BLIND]).0, State::NoModels);
    assert!(matches!(found("not json", &[]).0, State::Failed { .. }));
}

#[test]
fn what_was_found_is_sent_to_the_app_by_name() {
    assert_eq!(serde_json::to_value(State::NoModels).unwrap(), json!({ "state": "no-models" }));
    assert_eq!(
        serde_json::to_value(offered(&["sees:4b"])).unwrap(),
        json!({ "state": "ready", "models": [{ "value": "sees:4b", "label": "sees:4b" }] })
    );
}

fn ask(transport: impl Transport) -> Result<String, ModelError> {
    ask_with_model("sees:4b", transport)
}

fn ask_with_model(model: &str, transport: impl Transport) -> Result<String, ModelError> {
    let size = Size::new(64, 36);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let picture = Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap();
    OllamaModel::new(model.into(), transport).next(&Ask {
        goal: "open the settings",
        picture: &picture,
        camera: None,
        controls: "#3 button \"Save\" 10 20\n",
        past: &[],
    })
}

#[test]
fn qwen_vision_models_are_told_to_use_the_normalized_coordinate_grid() {
    for model in ["qwen3.5:9b", "qwen3-vl:2b-instruct"] {
        let transport = FakeTransport::answering(200, r#"{"message":{"role":"assistant","content":"click 500 500"},"done":true}"#);

        assert_eq!(OllamaModel::new(model.into(), transport.clone()).scale(), Scale::Thousandths);
        ask_with_model(model, transport.clone()).unwrap();

        let posted = transport.posted();
        let instructions = posted[0].body["messages"][0]["content"].as_str().unwrap();
        assert!(instructions.contains("scale of 0 to 1000"), "{model}");
    }
}

#[test]
fn other_local_vision_models_keep_pixel_coordinates() {
    let transport = FakeTransport::answering(200, r#"{"message":{"role":"assistant","content":"click 10 20"},"done":true}"#);

    assert_eq!(OllamaModel::new("llava:7b".into(), transport.clone()).scale(), Scale::Pixels);
    ask_with_model("llava:7b", transport.clone()).unwrap();

    let posted = transport.posted();
    let instructions = posted[0].body["messages"][0]["content"].as_str().unwrap();
    assert!(instructions.contains("X and Y are pixels"));
}

#[test]
fn text_conversation_uses_local_text_without_images_and_honors_stop() {
    let reply = r#"{"message":{"role":"assistant","content":"The local model adds a concise point."},"done":true}"#;
    let transport = FakeTransport::answering(200, reply);
    let mut model = OllamaModel::new("qwen3.5:9b".into(), transport.clone());
    let stop = Stop::default();

    assert_eq!(
        model.answer_text("public rules", "Topic and public transcript", &stop).unwrap(),
        "The local model adds a concise point."
    );
    let request = &transport.posted()[0];
    assert_eq!(request.url, "http://127.0.0.1:11434/api/chat");
    assert_eq!(request.body["messages"][0]["content"], "public rules");
    assert_eq!(request.body["messages"][1]["content"], "Topic and public transcript");
    assert!(request.body.get("tools").is_none());
    assert!(request.body.to_string().find("image").is_none());

    let stopped_transport = FakeTransport::answering(200, reply);
    let mut model = OllamaModel::new("qwen3.5:9b".into(), stopped_transport.clone());
    let stopped = Stop::default();
    stopped.ask();
    assert_eq!(model.answer_text("system", "prompt", &stopped), Err(ModelError::Stopped));
    assert!(stopped_transport.posted().is_empty());
}

#[test]
fn opted_in_listen_in_answer_sends_one_camera_image_to_local_ollama() {
    let reply = r#"{"message":{"role":"assistant","content":"The camera shows the setup."},"done":true}"#;
    let transport = FakeTransport::answering(200, reply);
    let mut model = OllamaModel::new("qwen3.5:9b".into(), transport.clone());
    let camera = common::camera_frame();

    assert_eq!(
        model
            .answer_text_with_camera("public rules", "Topic and public transcript", Some(&camera), &Stop::default())
            .unwrap(),
        "The camera shows the setup."
    );
    let request = &transport.posted()[0].body;
    assert_eq!(request["messages"][1]["images"].as_array().unwrap().len(), 1);
    assert!(request["messages"][1]["content"].as_str().unwrap().contains("latest still"));
    assert!(request["messages"][1]["images"][0].as_str().unwrap().starts_with("/9j/"));
}

#[test]
fn a_goal_is_asked_with_the_picture_and_without_thinking_first() {
    let transport = FakeTransport::answering(200, r##"{"message":{"role":"assistant","content":"click #3"},"done":true}"##);

    assert_eq!(ask(transport.clone()).unwrap(), "click #3");

    let posted = &transport.posted()[0];
    assert_eq!(posted.url, "http://127.0.0.1:11434/api/chat");
    assert_eq!(posted.key, None);
    assert_eq!(posted.body["model"], "sees:4b");
    assert_eq!(posted.body["think"], false);
    assert_eq!(posted.body["stream"], false);
    let question = &posted.body["messages"][1];
    let text = question["content"].as_str().unwrap();
    assert!(text.contains("Goal: open the settings"));
    assert!(text.contains("#3 button"));
    // "/9j/" is how every JPEG starts once it is written in base64.
    assert!(question["images"][0].as_str().unwrap().starts_with("/9j/"));
}

#[test]
fn an_explicitly_shared_camera_still_is_the_second_local_vision_image() {
    let transport = FakeTransport::answering(200, r#"{"message":{"role":"assistant","content":"wait 100"},"done":true}"#);
    let size = Size::new(64, 36);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let screen = Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap();
    let camera = common::camera_frame();

    OllamaModel::new("sees:4b".into(), transport.clone())
        .next(&Ask {
            goal: "check the user-facing setup",
            picture: &screen,
            camera: Some(&camera),
            controls: "",
            past: &[],
        })
        .unwrap();

    let question = &transport.posted()[0].body["messages"][1];
    assert_eq!(question["images"].as_array().unwrap().len(), 2);
    assert!(question["content"].as_str().unwrap().contains("live camera still"));
    assert!(question["images"][1].as_str().unwrap().starts_with("/9j/"));
}

#[test]
fn the_fast_vision_setting_uses_a_768_pixel_frame_for_local_ollama() {
    let model = OllamaModel::new("sees:4b".into(), FakeTransport::answering(200, "")).with_vision_mode(VisionMode::Fast);

    assert_eq!(model.frame_width(), 768);
}

#[test]
fn warming_a_local_model_sends_no_prompt_or_picture_and_keeps_it_loaded() {
    let transport = FakeTransport::answering(200, r#"{"model":"sees:4b","done":true}"#);
    let model = OllamaModel::new("sees:4b".into(), transport.clone());

    model.warm().unwrap();

    let posted = &transport.posted()[0];
    assert_eq!(posted.url, "http://127.0.0.1:11434/api/generate");
    assert_eq!(posted.key, None);
    assert_eq!(posted.body["model"], "sees:4b");
    assert_eq!(posted.body["keep_alive"], "10m");
    assert_eq!(posted.body["options"]["num_ctx"], 16_384);
    assert_eq!(posted.body.as_object().unwrap().len(), 3, "{:#}", posted.body);
}

#[test]
fn a_failed_local_model_warmup_is_reported() {
    let transport = FakeTransport::answering(503, r#"{"error":"model service unavailable"}"#);
    let model = OllamaModel::new("sees:4b".into(), transport);

    let error = model.warm().unwrap_err();

    assert!(matches!(error, ModelError::Refused { status: 503, .. }));
}

#[test]
fn streamed_ollama_deltas_arrive_before_the_full_ndjson_reply() {
    let wire = concat!(
        r#"{"message":{"role":"assistant","content":"click "},"done":false}"#,
        "\n",
        r##"{"message":{"role":"assistant","content":"#3"},"done":false}"##,
        "\n",
        r#"{"message":{"role":"assistant","content":"\n"},"done":true}"#,
        "\n",
    );
    let transport = FakeTransport::answering(200, wire);
    let size = Size::new(64, 36);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let picture = Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap();
    let mut model = OllamaModel::new("sees:4b".into(), transport.clone());
    let mut deltas = Vec::new();

    let reply = model
        .next_stream_until(
            &Ask {
                goal: "open the settings",
                picture: &picture,
                camera: None,
                controls: "#3 button \"Save\" 10 20\n",
                past: &[],
            },
            &mut |delta| deltas.push(delta.to_owned()),
            &mut || false,
        )
        .unwrap();

    assert_eq!(reply, "click #3\n");
    assert_eq!(deltas, ["click ", "#3", "\n"]);
    let posted = &transport.posted()[0];
    assert_eq!(posted.body["stream"], true);
    assert_eq!(posted.body["think"], false);
    assert_eq!(posted.body["keep_alive"], "10m");
    assert_eq!(posted.body["options"]["num_predict"], 64);
}

#[test]
fn streamed_ollama_keeps_json_lines_split_across_network_chunks() {
    let wire = concat!(
        r#"{"message":{"role":"assistant","content":"click #3"},"done":false}"#,
        "\n",
        r#"{"message":{"role":"assistant","content":"\n"},"done":true}"#,
        "\n",
    );
    let transport = SplitStreamTransport { body: wire.to_owned() };
    let size = Size::new(64, 36);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let picture = Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap();
    let mut model = OllamaModel::new("sees:4b".into(), transport);
    let mut deltas = Vec::new();

    let reply = model
        .next_stream(
            &Ask {
                goal: "open the settings",
                picture: &picture,
                camera: None,
                controls: "",
                past: &[],
            },
            &mut |delta| deltas.push(delta.to_owned()),
        )
        .unwrap();

    assert_eq!(reply, "click #3\n");
    assert_eq!(deltas, ["click #3", "\n"]);
}

#[test]
fn an_ollama_stream_which_ends_before_done_is_not_accepted_as_complete() {
    let wire = r#"{"message":{"role":"assistant","content":"click #3"},"done":false}"#;
    let transport = FakeTransport::answering(200, wire);
    let size = Size::new(64, 36);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let picture = Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap();
    let mut model = OllamaModel::new("sees:4b".into(), transport);

    let error = model
        .next_stream(
            &Ask {
                goal: "open the settings",
                picture: &picture,
                camera: None,
                controls: "",
                past: &[],
            },
            &mut |_| {},
        )
        .unwrap_err();

    assert!(matches!(error, ModelError::Unreadable(message) if message.contains("before the answer finished")));
}

#[test]
fn a_stopped_stream_does_not_send_a_request() {
    let transport = FakeTransport::answering(200, "");
    let size = Size::new(64, 36);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let picture = Frame::new(display, size, vec![128; 4 * 64 * 36]).unwrap();
    let mut model = OllamaModel::new("sees:4b".into(), transport.clone());

    let result = model.next_stream_until(
        &Ask {
            goal: "open the settings",
            picture: &picture,
            camera: None,
            controls: "",
            past: &[],
        },
        &mut |_| {},
        &mut || true,
    );

    assert_eq!(result, Err(ModelError::Stopped));
    assert!(transport.posted().is_empty());
}

#[test]
fn an_ollama_that_was_closed_is_named() {
    let error = ask(FakeTransport::failing("nothing is running at http://127.0.0.1:11434.")).unwrap_err();

    assert_eq!(
        error.to_string(),
        "The model could not be reached: nothing is running at http://127.0.0.1:11434. Check that Ollama is running."
    );
}

#[test]
fn a_model_that_is_gone_is_refused_in_ollamas_words() {
    let error = ask(FakeTransport::answering(404, r#"{"error":"model 'sees:4b' not found"}"#)).unwrap_err();

    assert_eq!(error.to_string(), "The model rejected the request (404): model 'sees:4b' not found");
}
