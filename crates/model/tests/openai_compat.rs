use opendive_core::{Ask, Display, Frame, Model, ModelError, Point, Size};
use opendive_model::fakes::FakeTransport;
use opendive_model::openai_compat::{OpenAiCompatConfig, OpenAiCompatModel};
use serde_json::json;

mod common;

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

fn ask(picture: &Frame) -> Ask<'_> {
    Ask {
        goal: "open the settings",
        picture,
        camera: None,
        controls: "#3 button \"Save\" 10 20\n",
        past: &[],
    }
}

/// The stub is off by default, and while off it is inert: asked anyway, it refuses
/// before the transport is touched, so nothing is ever sent anywhere.
#[test]
fn the_disabled_stub_makes_no_network_calls() {
    let config = OpenAiCompatConfig::from_env(|_| None);
    assert!(!config.enabled, "the provider is disabled by default");

    let transport = FakeTransport::answering(200, r#"{"choices":[{"message":{"content":"click 1"}}]}"#);
    let mut model = OpenAiCompatModel::new(config, transport.clone());
    assert!(!model.is_enabled());

    let picture = picture();
    let answer = model.next(&ask(&picture));
    assert!(
        matches!(answer, Err(ModelError::NotSetUp(_))),
        "a disabled provider refuses: {answer:?}"
    );
    assert!(transport.posted().is_empty(), "nothing was sent: {:?}", transport.posted());
}

/// Naming an address and a model is not enough: only the explicit enabling value
/// turns the provider on.
#[test]
fn only_the_enabling_value_turns_it_on() {
    let named = |name: &str| match name {
        opendive_model::openai_compat::BASE_URL => Some("http://127.0.0.1:8080".to_owned()),
        opendive_model::openai_compat::MODEL => Some("qwen-local".to_owned()),
        _ => None,
    };
    assert!(!OpenAiCompatConfig::from_env(named).enabled);

    let enabled = |name: &str| match name {
        opendive_model::openai_compat::ENABLED => Some("true".to_owned()),
        _ => named(name),
    };
    let config = OpenAiCompatConfig::from_env(enabled);
    assert!(config.enabled);
    assert_eq!(config.chat_completions_url(), "http://127.0.0.1:8080/chat/completions");
}

/// Enabled, the stub speaks the OpenAI chat shape the existing routing already uses:
/// one POST to the chat completions path, the model named, the picture carried as an
/// `image_url`, and the reply read from the first choice.
#[test]
fn the_enabled_stub_speaks_the_chat_shape() {
    let config = OpenAiCompatConfig::from_env(|name| match name {
        opendive_model::openai_compat::ENABLED => Some("1".to_owned()),
        opendive_model::openai_compat::BASE_URL => Some("http://127.0.0.1:8080".to_owned()),
        opendive_model::openai_compat::MODEL => Some("qwen-local".to_owned()),
        _ => None,
    });
    assert!(config.enabled);
    let transport = FakeTransport::answering(200, r#"{"choices":[{"message":{"content":"click 1"}}]}"#);
    let mut model = OpenAiCompatModel::new(config, transport.clone());

    let picture = picture();
    let reply = model.next(&ask(&picture)).expect("the stub answers when enabled");
    assert_eq!(reply, "click 1");

    let posted = transport.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].url, "http://127.0.0.1:8080/chat/completions");
    assert_eq!(posted[0].body["model"], json!("qwen-local"));
    assert_eq!(posted[0].body["messages"][1]["content"][1]["type"], json!("image_url"));
}

#[test]
fn an_explicitly_shared_camera_still_is_added_to_the_enabled_provider_request() {
    let config = OpenAiCompatConfig::from_env(|name| match name {
        opendive_model::openai_compat::ENABLED => Some("1".to_owned()),
        opendive_model::openai_compat::BASE_URL => Some("http://127.0.0.1:8080".to_owned()),
        opendive_model::openai_compat::MODEL => Some("qwen-local".to_owned()),
        _ => None,
    });
    let transport = FakeTransport::answering(200, r#"{"choices":[{"message":{"content":"wait 100"}}]}"#);
    let screen = picture();
    let camera = common::camera_frame();
    let mut request = ask(&screen);
    request.camera = Some(&camera);

    OpenAiCompatModel::new(config, transport.clone()).next(&request).unwrap();

    let content = &transport.posted()[0].body["messages"][1]["content"];
    assert!(content[2]["text"].as_str().unwrap().contains("live camera still"));
    assert!(
        content[3]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,/9j/")
    );
}
