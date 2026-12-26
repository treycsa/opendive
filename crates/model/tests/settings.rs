use std::fs;
use std::path::PathBuf;

use opendive_model::{Config, Provider, Settings, VisionMode};

/// A place for one test's file that no other test uses. It is emptied first.
fn place(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("opendive-settings-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    folder.join("app").join("settings.json")
}

fn openai() -> Settings {
    Settings::new(Provider::OpenAi, "sk-test-0123456789", "")
}

#[test]
fn what_was_saved_is_read_back() {
    let file = place("read-back");
    let settings = Settings::new(Provider::OpenRouter, "or-test-0123456789", "google/some-model");

    settings.save(&file).unwrap();

    assert_eq!(Settings::read(&file), Some(settings));
}

#[test]
fn saving_again_replaces_what_was_saved() {
    let file = place("replace");
    Settings::new(Provider::OpenRouter, "or-a-much-longer-key-than-the-next", "google/some-model")
        .save(&file)
        .unwrap();

    openai().save(&file).unwrap();

    assert_eq!(Settings::read(&file), Some(openai()));
}

#[test]
fn with_nothing_saved_there_are_no_settings() {
    assert_eq!(Settings::read(&place("nothing")), None);
}

#[test]
fn a_file_that_is_not_settings_counts_as_none() {
    let file = place("garbage");
    fs::create_dir_all(file.parent().unwrap()).unwrap();

    for garbage in ["", "not json", r#"{"provider":"openai"}"#, r#"{"provider":"acme","key":"k"}"#] {
        fs::write(&file, garbage).unwrap();
        assert_eq!(Settings::read(&file), None, "{garbage}");
    }
}

#[test]
fn the_file_names_the_provider_in_plain_words() {
    let file = place("words");

    openai().save(&file).unwrap();

    let written: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(written, serde_json::json!({ "provider": "openai", "key": "sk-test-0123456789" }));
}

#[cfg(unix)]
#[test]
fn only_its_owner_may_read_the_file() {
    use std::os::unix::fs::PermissionsExt;
    let file = place("owner");

    openai().save(&file).unwrap();

    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn forgetting_deletes_the_file_and_having_none_is_fine() {
    let file = place("forget");
    openai().save(&file).unwrap();

    Settings::forget(&file).unwrap();
    Settings::forget(&file).unwrap();

    assert_eq!(Settings::read(&file), None);
}

#[test]
fn the_space_around_the_key_and_the_model_is_left_out() {
    let settings = Settings::new(Provider::OpenAi, "  sk-test-0123456789\n", "  some-model ");

    assert_eq!(settings.key(), "sk-test-0123456789");
    assert_eq!(settings.model.as_deref(), Some("some-model"));
}

#[test]
fn an_empty_model_means_the_usual_one() {
    assert_eq!(Settings::new(Provider::OpenAi, "sk-test-0123456789", "  ").model, None);
}

#[test]
fn a_new_key_is_saved_whatever_was_saved_before() {
    let changed = Settings::changed(Some(&openai()), Provider::OpenRouter, "or-new-0123456789", "", "").unwrap();

    assert_eq!(changed, Settings::new(Provider::OpenRouter, "or-new-0123456789", ""));
}

#[test]
fn an_empty_key_keeps_the_saved_one_so_the_model_can_change_alone() {
    let changed = Settings::changed(Some(&openai()), Provider::OpenAi, " ", "another-model", "").unwrap();

    assert_eq!(changed.key(), "sk-test-0123456789");
    assert_eq!(changed.model.as_deref(), Some("another-model"));
}

#[test]
fn an_empty_key_is_nothing_to_save_without_one_saved_for_that_provider() {
    let missing = Err("Paste your key first.");
    assert_eq!(Settings::changed(None, Provider::OpenAi, "", "", ""), missing);
    assert_eq!(Settings::changed(Some(&openai()), Provider::OpenRouter, "", "", ""), missing);
}

#[test]
fn only_the_end_of_the_key_is_shown() {
    assert_eq!(openai().key_end(), "6789");
}

#[test]
fn none_of_a_short_key_is_shown() {
    assert_eq!(Settings::new(Provider::OpenAi, "short-key", "").key_end(), "");
}

#[test]
fn the_key_is_never_printed() {
    let printed = format!("{:?}", openai());

    assert!(!printed.contains("sk-test"), "{printed}");
    assert!(printed.contains("<hidden>"));
}

#[test]
fn saved_settings_make_the_setup() {
    let config = Config::from_settings(&openai()).unwrap();

    assert_eq!(config.provider, Provider::OpenAi);
    assert_eq!(config.url, "https://api.openai.com/v1/chat/completions");
    assert_eq!(config.key(), Some("sk-test-0123456789"));
    assert!(!config.model.is_empty());
    assert!(config.speech_model.is_some());
}

#[test]
fn the_model_named_in_settings_replaces_the_usual_one() {
    let settings = Settings::new(Provider::OpenRouter, "or-test-0123456789", "google/some-model");

    let config = Config::from_settings(&settings).unwrap();

    assert_eq!(config.provider, Provider::OpenRouter);
    assert_eq!(config.url, "https://openrouter.ai/api/v1/chat/completions");
    assert_eq!(config.model, "google/some-model");
}

#[test]
fn a_chatgpt_subscription_is_saved_with_no_key() {
    let file = place("chatgpt");
    let changed = Settings::changed(Some(&openai()), Provider::ChatGpt, "a key left in the box", "", "").unwrap();

    changed.save(&file).unwrap();

    let written: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(written, serde_json::json!({ "provider": "chatgpt", "key": "" }));
    assert_eq!(Settings::read(&file), Some(changed));
}

#[test]
fn a_chatgpt_subscription_is_never_asked_with_a_key() {
    assert!(Config::from_settings(&Settings::new(Provider::ChatGpt, "", "")).is_err());
}

#[test]
fn a_chatgpt_subscription_leaves_no_key_to_keep_for_another_provider() {
    let chatgpt = Settings::new(Provider::ChatGpt, "", "");

    assert!(Settings::changed(Some(&chatgpt), Provider::OpenAi, "", "", "").is_err());
}

/// A server of the person's own, set up in the app with nothing saved before.
fn server(key: &str, address: &str) -> Result<Settings, &'static str> {
    Settings::changed(None, Provider::Other, key, "local-model", address)
}

#[test]
fn a_server_of_ones_own_needs_no_key_and_is_read_back() {
    let file = place("server");
    let settings = server("", "http://localhost:1234/v1").unwrap();

    settings.save(&file).unwrap();

    let written: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        written,
        serde_json::json!({ "provider": "server", "key": "", "model": "local-model", "address": "http://localhost:1234/v1" })
    );
    assert_eq!(Settings::read(&file), Some(settings));
}

#[test]
fn vision_mode_is_saved_and_old_settings_keep_the_detailed_default() {
    let file = place("vision-mode");
    let mut settings = server("", "http://localhost:1234/v1").unwrap();
    settings.vision_mode = VisionMode::Fast;

    settings.save(&file).unwrap();

    assert_eq!(Settings::read(&file), Some(settings));
    assert_eq!(
        serde_json::from_str::<Settings>(r#"{"provider":"server","key":"","model":"qwen","address":"http://localhost:1234/v1"}"#)
            .unwrap()
            .vision_mode,
        VisionMode::Detailed
    );
}

#[test]
fn fast_vision_config_uses_a_smaller_frame_and_low_detail() {
    let mut settings = server("", "http://localhost:1234/v1").unwrap();
    settings.vision_mode = VisionMode::Fast;

    let config = Config::from_settings(&settings).unwrap();

    assert_eq!(config.vision_mode.frame_width(), 768);
    assert_eq!(config.vision_mode.detail(), "low");
}

#[test]
fn a_server_of_ones_own_is_asked_at_its_address() {
    let keyless = Config::from_settings(&server("", "http://localhost:1234/v1").unwrap()).unwrap();
    let keyed = Config::from_settings(&server("a-key", "https://models.example.com/v1").unwrap()).unwrap();

    assert_eq!(keyless.provider, Provider::Other);
    assert_eq!(keyless.url, "http://localhost:1234/v1/chat/completions");
    assert_eq!(keyless.model, "local-model");
    assert_eq!(keyless.key(), None);
    assert_eq!(keyless.speech_url, "http://localhost:1234/v1/audio/transcriptions");
    assert!(keyless.speech_model.is_some());
    assert_eq!(keyed.url, "https://models.example.com/v1/chat/completions");
    assert_eq!(keyed.key(), Some("a-key"));
}

#[test]
fn a_server_of_ones_own_needs_its_model_named() {
    let unnamed = Settings::changed(None, Provider::Other, "", " ", "http://localhost:1234/v1");

    assert_eq!(unnamed, Err("Enter a model name."));
}

#[test]
fn a_servers_key_is_kept_for_its_own_address_only() {
    let saved = server("a-key", "https://one.example.com/v1").unwrap();
    let again = |address| Settings::changed(Some(&saved), Provider::Other, "", "another-model", address).unwrap();

    assert_eq!(again("https://one.example.com/v1/").key(), "a-key");
    assert_eq!(again("https://two.example.com/v1").key(), "");
}

#[test]
fn an_address_is_kept_without_what_the_app_adds_itself() {
    for (written, kept) in [
        ("  http://localhost:1234/v1/ ", "http://localhost:1234/v1"),
        ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
        ("http://[::1]:8080/v1", "http://[::1]:8080/v1"),
        ("https://example.com/v1/chat/completions", "https://example.com/v1"),
        ("HTTPS://Example.com/api/v1", "https://example.com/api/v1"),
    ] {
        assert_eq!(server("", written).unwrap().address.as_deref(), Some(kept), "{written}");
    }
}

#[test]
fn an_address_that_is_not_safe_or_not_whole_is_refused() {
    for (written, why) in [
        ("", "Enter the server's address"),
        ("localhost:1234/v1", "Enter the full address"),
        ("example.com/v1", "Enter the full address"),
        ("file:///etc/passwd", "Enter the full address"),
        ("http://192.168.1.5:1234/v1", "Use https://"),
        ("http://localhost.example.com/v1", "Use https://"),
        ("https://name:secret@example.com/v1", "Remove the name and password"),
        ("https://example.com/v1?key=secret", "Remove the ?"),
        ("https://example.com/v1#part", "Remove the ?"),
    ] {
        let refused = server("", written).unwrap_err();
        assert!(refused.starts_with(why), "{written}: {refused}");
    }
}

#[test]
fn ollama_is_saved_with_its_model_and_no_key() {
    let choose = |model| Settings::changed(Some(&openai()), Provider::Ollama, "a key left in the box", model, "");

    let settings = choose("qwen3-vl:4b").unwrap();

    assert_eq!(settings, Settings::new(Provider::Ollama, "", "qwen3-vl:4b"));
    assert_eq!(serde_json::to_value(&settings).unwrap()["provider"], "ollama");
    assert_eq!(choose(""), Err("Enter a model name."));
    assert!(Config::from_settings(&settings).is_err());
}
