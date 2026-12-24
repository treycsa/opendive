//! The languages the model knows, in the order it numbers them.

const LANGUAGES: &str = "en zh de es ru ko fr ja pt tr pl ca nl ar sv it id hi fi vi he uk el ms cs ro da hu ta no th ur hr bg lt la \
    mi ml cy sk te fa lv bn sr az sl kn et mk br eu is hy ne mn bs kk sq sw gl mr pa si km sn yo so af oc ka be tg sd gu am yi lo \
    uz fo ht ps tk nn mt sa lb my bo tl mg as tt haw ln ha ba jw su";

/// The numbers of the languages a person may be speaking: those of their computer, named as in
/// `en-US`, and English. The model only picks among these. Left to pick from all it knows, it can
/// take a few words said with an accent for another language, and write them down in that.
pub fn spoken(tags: &[String]) -> Vec<u32> {
    let mut spoken = vec![0];
    for tag in tags {
        if let Some(number) = number(tag)
            && !spoken.contains(&number)
        {
            spoken.push(number);
        }
    }
    spoken
}

/// The number of one language tag that the model knows.
pub fn number(tag: &str) -> Option<u32> {
    let code = tag.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
    // The names some systems use for the same languages.
    let code = match code.as_str() {
        "nb" => "no",
        "fil" => "tl",
        "iw" => "he",
        "jv" => "jw",
        code => code,
    };
    (0..).zip(LANGUAGES.split_whitespace()).find(|&(_, known)| known == code).map(|(number, _)| number)
}

pub fn canonical(tag: &str) -> Option<&'static str> {
    let number = number(tag)? as usize;
    LANGUAGES.split_whitespace().nth(number)
}

pub fn codes() -> Vec<&'static str> {
    LANGUAGES.split_whitespace().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(tags: &[&str]) -> Vec<u32> {
        spoken(&tags.iter().map(|&tag| tag.to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn every_language_has_its_number() {
        assert_eq!(LANGUAGES.split_whitespace().count(), 99);
    }

    #[test]
    fn english_is_always_among_them() {
        assert_eq!(of(&[]), [0]);
        assert_eq!(of(&["en-IN", "en"]), [0]);
        assert_eq!(of(&["de-DE", "en-US", "hi"]), [0, 2, 17]);
    }

    #[test]
    fn a_language_the_model_does_not_know_is_left_out() {
        assert_eq!(of(&["tlh", "", "nb-NO"]), [0, 29]);
    }
}
