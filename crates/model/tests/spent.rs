use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use opendive_core::{Ask, Display, Frame, Model, Point, Size, Sound};
use opendive_model::fakes::FakeTransport;
use opendive_model::{ChatModel, Config, SpeechModel, Spent};

fn config() -> Config {
    Config::from_env(|name| (name == "OPENROUTER_API_KEY").then(|| "or-test".to_owned())).unwrap()
}

/// What is reported when the model answers with this `usage`, and whether its reply was read.
fn spent_on(answer: &str) -> (Vec<Spent>, bool) {
    spent_with(config(), answer)
}

fn spent_with(config: Config, answer: &str) -> (Vec<Spent>, bool) {
    let size = Size::new(4, 4);
    let display = Display {
        id: 1,
        origin: Point::new(0, 0),
        size,
        primary: true,
    };
    let picture = Frame::new(display, size, vec![128; 4 * 4 * 4]).unwrap();
    let record = Arc::new(Mutex::new(Vec::new()));
    let kept = record.clone();
    let reply = ChatModel::new(config, FakeTransport::answering(200, answer))
        .with_spent(move |spent| kept.lock().unwrap().push(spent))
        .next(&Ask {
            goal: "open the settings",
            picture: &picture,
            camera: None,
            controls: "",
            past: &[],
        });
    let spent = record.lock().unwrap().clone();
    (spent, reply.is_ok())
}

fn answer(usage: &str) -> String {
    format!(r#"{{"choices":[{{"message":{{"content":"click 1 2"}}}}],"usage":{usage}}}"#)
}

fn dollars(dollars: f64) -> Spent {
    Spent { dollars, tokens: 0 }
}

#[test]
fn the_price_the_provider_names_is_what_was_spent() {
    let usage = r#"{"total_tokens":1200,"cost":0.0042,"cost_details":{"upstream_inference_cost":0.0042}}"#;

    assert_eq!(spent_on(&answer(usage)), (vec![dollars(0.0042)], true));
}

#[test]
fn with_a_key_of_ones_own_behind_the_providers_both_charges_count() {
    let usage = r#"{"total_tokens":1200,"cost":0.5,"is_byok":true,"cost_details":{"upstream_inference_cost":10}}"#;

    assert_eq!(spent_on(&answer(usage)).0, [dollars(10.5)]);
}

#[test]
fn when_only_the_fee_is_named_the_tokens_are_counted_beside_it() {
    let usage = r#"{"total_tokens":1200,"cost":0.5,"is_byok":true}"#;

    assert_eq!(
        spent_on(&answer(usage)).0,
        [Spent {
            dollars: 0.5,
            tokens: 1200
        }]
    );
}

#[test]
fn without_a_price_the_tokens_are_counted() {
    let usage = r#"{"prompt_tokens":1000,"completion_tokens":200,"total_tokens":1200}"#;

    assert_eq!(
        spent_on(&answer(usage)).0,
        [Spent {
            dollars: 0.0,
            tokens: 1200
        }]
    );
}

#[test]
fn nothing_is_reported_for_an_answer_that_was_free_or_does_not_say() {
    for usage in ["null", "{}", r#"{"total_tokens":1200,"cost":0}"#] {
        assert_eq!(spent_on(&answer(usage)), (vec![], true), "{usage}");
    }
}

#[test]
fn a_price_that_makes_no_sense_is_not_believed() {
    for cost in ["-1", "\"much\"", "null"] {
        let usage = format!(r#"{{"cost":{cost}}}"#);
        assert_eq!(spent_on(&answer(&usage)).0, [], "{cost}");
    }
}

#[test]
fn an_answer_that_cannot_be_used_was_still_paid_for() {
    assert_eq!(spent_on(r#"{"choices":[],"usage":{"cost":0.01}}"#), (vec![dollars(0.01)], false));
}

#[test]
fn writing_speech_down_is_counted_too() {
    let record = Arc::new(Mutex::new(Vec::new()));
    let kept = record.clone();
    let answer = r#"{"text":"hello","usage":{"seconds":9.2,"total_tokens":113,"cost":0.000508}}"#;

    SpeechModel::new(config(), FakeTransport::answering(200, answer))
        .unwrap()
        .with_spent(move |spent| kept.lock().unwrap().push(spent))
        .words(&Sound::from_microphone(16_000, 1, &[0.0; 8_000]))
        .unwrap();

    assert_eq!(*record.lock().unwrap(), [dollars(0.000_508)]);
}

/// A place for one test's file that no other test uses. It is emptied first.
fn place(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("opendive-spent-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    folder.join("app").join("spent.json")
}

#[test]
fn the_total_is_kept_and_added_to() {
    let file = place("added");
    for _ in 0..2 {
        let mut total = Spent::read(&file);
        total += Spent { dollars: 0.25, tokens: 10 };
        total.save(&file).unwrap();
    }

    assert_eq!(Spent::read(&file), Spent { dollars: 0.5, tokens: 20 });
}

#[test]
fn a_total_that_is_missing_or_cannot_be_read_starts_from_nothing() {
    let file = place("garbage");
    assert_eq!(Spent::read(&file), Spent::default());

    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "not json").unwrap();

    assert_eq!(Spent::read(&file), Spent::default());
}

#[test]
fn a_server_of_ones_own_costs_nothing_unless_it_names_a_price() {
    let local = || {
        let vars = [("OPENDIVE_BASE_URL", "http://localhost:1234/v1"), ("OPENDIVE_MODEL", "local-model")];
        Config::from_env(|name| vars.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned())).unwrap()
    };

    assert_eq!(spent_with(local(), &answer(r#"{"total_tokens":1200}"#)).0, []);
    assert_eq!(
        spent_with(local(), &answer(r#"{"total_tokens":1200,"cost":0.5}"#)).0,
        [dollars(0.5)]
    );
}
