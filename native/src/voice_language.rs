//! The language used when the microphone is written down.

use std::rc::Rc;

use crate::desktop::{Desktop, message_of};

const NAMES: &str = "English Chinese German Spanish Russian Korean French Japanese Portuguese Turkish Polish Catalan Dutch Arabic Swedish Italian Indonesian Hindi Finnish Vietnamese Hebrew Ukrainian Greek Malay Czech Romanian Danish Hungarian Tamil Norwegian Thai Urdu Croatian Bulgarian Lithuanian Latin Maori Malayalam Welsh Slovak Telugu Persian Latvian Bengali Serbian Azerbaijani Slovenian Kannada Estonian Macedonian Breton Basque Icelandic Armenian Nepali Mongolian Bosnian Kazakh Albanian Swahili Galician Marathi Punjabi Sinhala Khmer Shona Yoruba Somali Afrikaans Occitan Georgian Belarusian Tajik Sindhi Gujarati Amharic Yiddish Lao Uzbek Faroese Haitian_Creole Pashto Turkmen Nynorsk Maltese Sanskrit Luxembourgish Burmese Tibetan Tagalog Malagasy Assamese Tatar Hawaiian Lingala Hausa Bashkir Javanese Sundanese";

pub struct VoiceLanguageSetting {
    desktop: Rc<dyn Desktop>,
    language: Option<String>,
    problem: String,
}

impl VoiceLanguageSetting {
    pub fn new(desktop: Rc<dyn Desktop>) -> Self {
        let language = desktop.voice_language();
        Self { desktop, language, problem: String::new() }
    }

    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    pub fn label(&self) -> String {
        self.language.as_deref().map_or_else(|| "Automatic".to_owned(), language_name)
    }

    pub fn choices() -> Vec<(Option<String>, String)> {
        std::iter::once((None, "Automatic".to_owned()))
            .chain(
                opendive_whisper::Whisper::language_codes()
                    .into_iter()
                    .zip(NAMES.split_whitespace())
                    .map(|(code, name)| (Some(code.to_owned()), name.replace('_', " "))),
            )
            .collect()
    }

    pub fn problem(&self) -> &str {
        &self.problem
    }

    pub fn choose(&mut self, language: Option<&str>) {
        self.problem.clear();
        match self.desktop.set_voice_language(language) {
            Ok(language) => self.language = language,
            Err(error) => self.problem = message_of(&error),
        }
    }
}

fn language_name(code: &str) -> String {
    opendive_whisper::Whisper::language_codes()
        .into_iter()
        .zip(NAMES.split_whitespace())
        .find(|(known, _)| *known == code)
        .map_or_else(|| code.to_owned(), |(_, name)| name.replace('_', " "))
}
