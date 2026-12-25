//! Translation by Google Translate, without a key: the text goes to the
//! address its browser extension uses, which is free but not a documented
//! API. The language translated from is detected.

use crate::fetch;

pub const ICON: &str = "accessories-dictionary";

const URL: &str = "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&dt=t&tl=";

/// Each language's code and name. Of two that start alike, the one meant by
/// the shorter name comes first.
const LANGUAGES: &str = "\
    af Afrikaans, sq Albanian, am Amharic, ar Arabic, hy Armenian, as Assamese, \
    az Azerbaijani, eu Basque, be Belarusian, bn Bengali, bs Bosnian, bg Bulgarian, \
    my Burmese, ca Catalan, ceb Cebuano, zh-CN Chinese Simplified, \
    zh-TW Chinese Traditional, co Corsican, hr Croatian, cs Czech, da Danish, \
    nl Dutch, en English, eo Esperanto, et Estonian, tl Filipino, fi Finnish, \
    fr French, fy Frisian, gl Galician, ka Georgian, de German, el Greek, \
    gu Gujarati, ht Haitian Creole, ha Hausa, haw Hawaiian, iw Hebrew, hi Hindi, \
    hmn Hmong, hu Hungarian, is Icelandic, ig Igbo, id Indonesian, ga Irish, \
    it Italian, ja Japanese, jw Javanese, kn Kannada, kk Kazakh, km Khmer, \
    rw Kinyarwanda, ko Korean, ku Kurdish, ky Kyrgyz, lo Lao, la Latin, lv Latvian, \
    lt Lithuanian, lb Luxembourgish, mk Macedonian, mg Malagasy, ms Malay, \
    ml Malayalam, mt Maltese, mi Maori, mr Marathi, mn Mongolian, ne Nepali, \
    no Norwegian, or Odia, ps Pashto, fa Persian, pl Polish, pt Portuguese, \
    pt-PT Portuguese European, pa Punjabi, ro Romanian, ru Russian, sm Samoan, \
    gd Scottish Gaelic, sr Serbian, sr-Latn Serbian Latin, st Sesotho, sn Shona, \
    sd Sindhi, si Sinhala, sk Slovak, sl Slovenian, so Somali, es Spanish, \
    su Sundanese, sw Swahili, sv Swedish, tg Tajik, ta Tamil, tt Tatar, te Telugu, \
    th Thai, tr Turkish, tk Turkmen, uk Ukrainian, ur Urdu, ug Uyghur, uz Uzbek, \
    vi Vietnamese, cy Welsh, xh Xhosa, yi Yiddish, yo Yoruba, zu Zulu";

/// Codes that are English words: `what it has to be` ends in no language.
const WORDS: &[&str] = &["am", "as", "be", "hi", "is", "it", "my", "no", "or", "so"];

/// One language under three names; the detected one is a guess among them.
const ALIKE: &[&str] = &["bs", "hr", "sr"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
}

impl Language {
    /// `code` without its script or region.
    fn base(&self) -> &'static str {
        self.code.split('-').next().unwrap_or(self.code)
    }

    /// Whether a text detected as `code` needs no translation to it.
    fn is(&self, code: &str) -> bool {
        let base = code.split('-').next().unwrap_or(code);
        base == self.base() || ALIKE.contains(&base) && ALIKE.contains(&self.base())
    }
}

fn languages() -> impl Iterator<Item = Language> {
    LANGUAGES
        .split(", ")
        .filter_map(|entry| entry.split_once(' '))
        .map(|(code, name)| Language { code, name })
}

/// The languages `[translate] languages` lists by code or name, and what is
/// wrong with the rest.
pub fn configured(specs: &[String]) -> (Vec<Language>, Vec<String>) {
    let (mut found, mut warnings) = (Vec::new(), Vec::new());
    for spec in specs {
        let wanted = spec.trim();
        let is = |l: &Language| {
            l.code.eq_ignore_ascii_case(wanted) || l.name.eq_ignore_ascii_case(wanted)
        };
        match languages().find(is) {
            Some(language) if found.contains(&language) => {}
            Some(language) => found.push(language),
            None => warnings.push(format!("translate.languages: no language {spec:?}")),
        }
    }
    (found, warnings)
}

/// "English, German".
pub fn names(languages: &[Language]) -> String {
    let names: Vec<&str> = languages.iter().map(|l| l.name).collect();
    names.join(", ")
}

/// The language a query ends in, by code or name, or by how its name
/// starts: `serbian` is Serbian Latin when that is the one configured.
fn named(wanted: &str, configured: &[Language]) -> Option<Language> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let is = |l: &Language| {
        let name = l.name.to_lowercase();
        l.code.to_lowercase() == wanted && !WORDS.contains(&wanted.as_str())
            || name
                .strip_prefix(&wanted)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    };
    configured.iter().copied().chain(languages()).find(is)
}

/// What to translate, and to what.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub text: String,
    pub to: Vec<Language>,
    /// The query named the language, so it is used whatever is detected.
    pub named: bool,
}

/// `good morning to German` goes to that language, any other text to the
/// `configured` ones.
pub fn request(query: &str, configured: &[Language]) -> Request {
    let query = query.trim();
    if let Some((text, name)) = query.rsplit_once(" to ")
        && let Some(language) = named(name, configured)
    {
        return Request {
            text: text.trim().into(),
            to: vec![language],
            named: true,
        };
    }
    Request {
        text: query.into(),
        to: configured.to_vec(),
        named: false,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Translated {
    /// The name of the language detected.
    pub from: String,
    /// The text in each language asked for but its own.
    pub texts: Vec<(Language, String)>,
}

/// Asks for every language at once. One that fails is left out, unless all
/// do.
pub fn translate(request: &Request) -> Result<Translated, String> {
    let form = format!("q={}", crate::web::encode(&request.text));
    let replies: Vec<_> = std::thread::scope(|scope| {
        let ask = |language: &Language| {
            // Serbian comes in Cyrillic whichever script is asked for.
            let url = format!("{URL}{}", language.code.trim_end_matches("-Latn"));
            let form = &form;
            scope.spawn(move || parse(&fetch::post(&url, form)?))
        };
        let asked: Vec<_> = request.to.iter().map(ask).collect();
        asked
            .into_iter()
            .map(|reply| reply.join().unwrap_or_else(|_| Err("it crashed".into())))
            .collect()
    });
    let (mut from, mut texts, mut failed) = (None, Vec::new(), None);
    for (language, reply) in request.to.iter().zip(replies) {
        match reply {
            Ok((text, detected)) => {
                if request.named || !language.is(&detected) {
                    let latin = language.code.ends_with("-Latn");
                    texts.push((*language, if latin { to_latin(&text) } else { text }));
                }
                from.get_or_insert(detected);
            }
            Err(error) => failed = failed.or(Some(error)),
        }
    }
    let Some(from) = from else {
        return Err(failed.unwrap_or_else(|| "no language to translate to".into()));
    };
    let from = languages()
        .find(|l| l.code == from)
        .map_or(from, |l| l.name.into());
    Ok(Translated { from, texts })
}

/// A reply's text, which comes in sentences, and the code of the language
/// detected.
fn parse(json: &str) -> Result<(String, String), String> {
    let reply: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let sentences = reply[0].as_array().ok_or("a reply without a translation")?;
    let text: String = sentences.iter().filter_map(|s| s[0].as_str()).collect();
    Ok((text, reply[2].as_str().unwrap_or_default().into()))
}

/// Serbian Cyrillic in the Latin script.
fn to_latin(text: &str) -> String {
    const CYRILLIC: &str = "абвгдђежзијклмнопрстћуфхцчш";
    const LATIN: &str = "abvgdđežzijklmnoprstćufhcčš";
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let lower = c.to_lowercase().next().unwrap_or(c);
        let pair = match lower {
            'љ' => "lj",
            'њ' => "nj",
            'џ' => "dž",
            _ => {
                let at = CYRILLIC.chars().position(|x| x == lower);
                match at.and_then(|i| LATIN.chars().nth(i)) {
                    Some(latin) if c == lower => out.push(latin),
                    Some(latin) => out.extend(latin.to_uppercase()),
                    None => out.push(c),
                }
                continue;
            }
        };
        let (first, second) = pair.split_at(1);
        if c == lower {
            out.push_str(pair);
        } else if chars.peek().is_some_and(|next| next.is_uppercase()) {
            out.push_str(&pair.to_uppercase());
        } else {
            out.push_str(&first.to_uppercase());
            out.push_str(second);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(specs: &[&str]) -> Vec<Language> {
        let specs: Vec<String> = specs.iter().map(|s| s.to_string()).collect();
        configured(&specs).0
    }

    #[test]
    fn languages_are_configured_by_code_or_name() {
        let specs = ["en", "Serbian Latin", "GERMAN", "sr-latn", "klingon"].map(String::from);
        let (found, warnings) = configured(&specs);
        assert_eq!(names(&found), "English, Serbian Latin, German");
        assert_eq!(
            warnings,
            ["translate.languages: no language \"klingon\""],
            "one listed twice is no mistake"
        );
        assert!(languages().all(|l| !l.code.is_empty() && !l.name.contains("  ")));
        assert_eq!(languages().last().unwrap().name, "Zulu");
    }

    #[test]
    fn a_query_can_end_in_its_language() {
        let configured = list(&["en", "sr-Latn"]);
        let to = |query: &str| {
            let request = request(query, &configured);
            let codes: Vec<&str> = request.to.iter().map(|l| l.code).collect();
            (request.text, codes.join(" "), request.named)
        };
        let all = |text: &str| (text.to_string(), "en sr-Latn".to_string(), false);
        let one = |text: &str, code: &str| (text.to_string(), code.to_string(), true);
        assert_eq!(to(" good morning "), all("good morning"));
        assert_eq!(to("good morning to German"), one("good morning", "de"));
        assert_eq!(to("welcome to Rome to it"), all("welcome to Rome to it"));
        assert_eq!(
            to("welcome to Rome to italian"),
            one("welcome to Rome", "it")
        );
        assert_eq!(to("hello to fr"), one("hello", "fr"));
        assert_eq!(to("what it has to be"), all("what it has to be"));
        assert_eq!(to("hello to chinese"), one("hello", "zh-CN"));
        // The configured script wins over the other one.
        assert_eq!(to("hello to serbian"), one("hello", "sr-Latn"));
        assert_eq!(to("hello to serb"), all("hello to serb"));
        assert_eq!(to("hello to "), all("hello to"));
    }

    #[test]
    fn replies_join_their_sentences() {
        let reply = r#"[[["Guten Morgen. ","Good morning. ",null,null,10],
            ["Bis bald","See you soon",null,null,10]],null,"en",null]"#;
        assert_eq!(
            parse(reply).unwrap(),
            ("Guten Morgen. Bis bald".into(), "en".into())
        );
        assert!(parse("[null,null,\"en\"]").is_err());
        assert!(parse("<html>").is_err());
    }

    #[test]
    fn a_text_in_a_language_needs_no_translation_to_it() {
        let [english, serbian] = list(&["en", "sr-Latn"])[..] else {
            panic!("two languages");
        };
        assert!(english.is("en") && !english.is("hr"));
        assert!(serbian.is("sr") && serbian.is("hr") && !serbian.is("sl"));
    }

    #[test]
    fn serbian_is_written_in_latin() {
        assert_eq!(
            to_latin("Добро јутро, Џоне! Љубав и ЊЕГОШ, ђак, 5 km"),
            "Dobro jutro, Džone! Ljubav i NJEGOŠ, đak, 5 km"
        );
    }
}
