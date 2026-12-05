//! The words a command can contain, for local recognition with a grammar (ADR 0028).
//!
//! The small Vosk model mishears names it hears rarely: «виталику» came out as «это легко».
//! Recognizing the same audio again with only the words of a wallet command (verbs, tokens,
//! numbers, the user's contact names) fixes that, but a closed vocabulary also pulls an
//! unknown word onto the nearest known one: «Виктору» became «виталик», «Пете» became
//! «пять». So the words that move money — numbers and names — are **critical**: the listener
//! uses the grammar text only when every critical word in it is confident, and otherwise
//! keeps the free text.
//!
//! Only the Russian vocabulary may replace the text. The small English model has no
//! «vitalik» in its lexicon, so its vocabulary pass drops the name entirely, while its free
//! «video leg» still lets Gemini find the contact (measured: English 6/12 with the vocabulary
//! text). The English vocabulary is a second reading of the numbers only.
//!
//! Pure logic, no Vosk: the listener feeds [`Vocabulary::grammar`] to the recognizer.

use std::collections::BTreeSet;

/// The word Vosk returns for speech outside the grammar.
pub const UNKNOWN: &str = "[unk]";

/// Longest name word turned into grammar forms, in characters.
const MAX_NAME_WORD_CHARS: usize = 30;

/// Language of a speech model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// `vosk-model-small-ru-*`.
    Russian,
    /// `vosk-model-small-en-*`.
    English,
}

impl Language {
    /// The language of a model folder by its name (`vosk-model-small-ru-0.22`), if known.
    #[must_use]
    pub fn of_model(folder_name: &str) -> Option<Self> {
        let name = folder_name.to_ascii_lowercase();
        if name.contains("-ru-") || name.ends_with("-ru") {
            Some(Self::Russian)
        } else if name.contains("-en-") || name.ends_with("-en") {
            Some(Self::English)
        } else {
            None
        }
    }
}

const RU_COMMAND: &[&str] = &[
    "переведи",
    "переведите",
    "перевести",
    "отправь",
    "отправьте",
    "отправить",
    "пошли",
    "перешли",
    "перекинь",
    "скинь",
    "кинь",
    "заплати",
    "оплати",
    "дай",
    "свапни",
    // How the small model hears «свапни»: without them the vocabulary pass maps it onto
    // numbers («два мне»).
    "своб",
    "своп",
    "не",
    "свапнуть",
    "свап",
    "обменяй",
    "обменять",
    "поменяй",
    "поменять",
    "конвертируй",
    "купи",
    "купить",
    "продай",
    "продать",
    "покажи",
    "баланс",
    "сколько",
    "какой",
    "мой",
    "у",
    "меня",
    "мне",
    "денег",
    "есть",
    "на",
    "в",
    "за",
    "по",
    "к",
    "с",
    // «виталик точка eth»: without it the vocabulary reading drops the ENS name.
    "точка",
    "ит",
    "иф",
    "и",
    "эфир",
    "эфира",
    "эфиров",
    "эфиры",
    "эфиром",
    "эфире",
    "доллар",
    "доллара",
    "долларов",
    "доллары",
    "долларах",
    "бакс",
    "бакса",
    "баксов",
    "цент",
    "цента",
    "центов",
    "токен",
    "токена",
    "токенов",
];

const RU_NUMBERS: &[&str] = &[
    "ноль",
    "нуля",
    "один",
    "одна",
    "одну",
    "одного",
    "одной",
    "два",
    "две",
    "двух",
    "три",
    "трёх",
    "трех",
    "четыре",
    "четырёх",
    "четырех",
    "пять",
    "пяти",
    "шесть",
    "шести",
    "семь",
    "семи",
    "восемь",
    "восьми",
    "девять",
    "девяти",
    "десять",
    "десяти",
    "одиннадцать",
    "двенадцать",
    "тринадцать",
    "четырнадцать",
    "пятнадцать",
    "шестнадцать",
    "семнадцать",
    "восемнадцать",
    "девятнадцать",
    "двадцать",
    "двадцати",
    "тридцать",
    "тридцати",
    "сорок",
    "пятьдесят",
    "шестьдесят",
    "семьдесят",
    "восемьдесят",
    "девяносто",
    "сто",
    "ста",
    "двести",
    "триста",
    "четыреста",
    "пятьсот",
    "шестьсот",
    "семьсот",
    "восемьсот",
    "девятьсот",
    "тысяча",
    "тысячи",
    "тысяч",
    "целых",
    "целая",
    "целую",
    "десятых",
    "десятая",
    "десятую",
    "сотых",
    "сотая",
    "сотую",
    // How the small model hears «сотую» after «целых»; `digits` reads it as hundredths.
    "сотовый",
    "тысячных",
    "тысячная",
    "тысячную",
    "половиной",
    "половина",
    "полтора",
    "полторы",
    "десятку",
    "десятка",
    "пятёрку",
    "пятерку",
    "сотку",
    "сотню",
    "сотня",
];

const EN_COMMAND: &[&str] = &[
    "send", "transfer", "pay", "give", "swap", "exchange", "convert", "buy", "sell", "trade",
    "show", "me", "my", "balance", "how", "much", "what", "is", "do", "i", "have", "to", "for",
    "into", "in", "on", "of", "ether", "eth", "ethereum", "dollar", "dollars", "usdc", "buck",
    "bucks", "cent", "cents", "token", "tokens", "a", "and", "u", "s", "d", "c", "money", "wallet",
    "check", "with", "some",
];

const EN_NUMBERS: &[&str] = &[
    "zero",
    "oh",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
    "twenty",
    "thirty",
    "forty",
    "fifty",
    "sixty",
    "seventy",
    "eighty",
    "ninety",
    "hundred",
    "thousand",
    "point",
    "half",
];

/// Whether `word` (lowercase) is a number word of `language`: the words whose confidence
/// decides whether an amount can be trusted.
#[must_use]
pub fn is_number_word(language: Language, word: &str) -> bool {
    let numbers = match language {
        Language::Russian => RU_NUMBERS,
        Language::English => EN_NUMBERS,
    };
    numbers.contains(&word)
}

/// Words of the vocabularies that any speech can produce: never evidence of the language.
const FUNCTION_WORDS: &[&str] = &[
    "у",
    "меня",
    "мне",
    "мой",
    "есть",
    "какой",
    "на",
    "в",
    "за",
    "по",
    "к",
    "и",
    "с",
    "не",
    "точка",
    "ит",
    "иф",
    "me",
    "my",
    "how",
    "what",
    "is",
    "do",
    "i",
    "have",
    "to",
    "for",
    "into",
    "in",
    "on",
    "of",
    "a",
    "and",
    "u",
    "s",
    "d",
    "c",
    "with",
    "some",
    "oh",
];

/// The same number word as the other reading writes it: the small model hears «сотую» after
/// «целых» as «сотовый», and `digits` reads both as hundredths.
#[must_use]
pub fn canonical_number(word: &str) -> &str {
    match word {
        "сотовый" => "сотую",
        other => other,
    }
}

/// The command vocabulary of one language; the Russian one has the user's contact names.
#[derive(Debug, Clone)]
pub struct Vocabulary {
    language: Language,
    words: BTreeSet<String>,
    names: BTreeSet<String>,
}

impl Vocabulary {
    /// The vocabulary of `language`: command words, numbers and, for Russian, the Russian
    /// forms of every contact name.
    #[must_use]
    pub fn for_language(language: Language, contact_names: &[String]) -> Self {
        match language {
            Language::Russian => Self::russian(contact_names),
            Language::English => Self::build(Language::English, EN_COMMAND, EN_NUMBERS, None),
        }
    }

    /// Command words, numbers and the Russian forms of every contact name.
    #[must_use]
    pub fn russian(contact_names: &[String]) -> Self {
        let names: BTreeSet<String> = contact_names
            .iter()
            .flat_map(|name| name_forms(name))
            .collect();
        Self::build(Language::Russian, RU_COMMAND, RU_NUMBERS, Some(names))
    }

    fn build(
        language: Language,
        command: &[&str],
        numbers: &[&str],
        names: Option<BTreeSet<String>>,
    ) -> Self {
        let names = names.unwrap_or_default();
        let words = command
            .iter()
            .chain(numbers)
            .map(|word| (*word).to_owned())
            .chain(names.iter().cloned())
            .collect();
        Self {
            language,
            words,
            names,
        }
    }

    /// Whether `word` carries a command: a verb, a token, a number or a balance word of
    /// this vocabulary, not a name and not a function word. A recognizer hearing a language
    /// it does not know still produces «do», «i», «on», «a», so those prove nothing.
    #[must_use]
    pub fn carries_command(&self, word: &str) -> bool {
        self.words.contains(word) && !self.names.contains(word) && !FUNCTION_WORDS.contains(&word)
    }

    /// Whether a confident reading with this vocabulary may replace the free text, or only
    /// check its numbers (English).
    #[must_use]
    pub fn may_replace_text(&self) -> bool {
        self.language == Language::Russian
    }

    /// The grammar for the recognizer: every word plus [`UNKNOWN`].
    #[must_use]
    pub fn grammar(&self) -> Vec<&str> {
        self.words
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(UNKNOWN))
            .collect()
    }

    /// A number or a name: a word that must be heard confidently before the grammar text is
    /// trusted over the free text.
    #[must_use]
    pub fn is_critical(&self, word: &str) -> bool {
        is_number_word(self.language, word) || self.names.contains(word)
    }
}

/// The Russian spoken forms of every contact name («Vitalik» → «виталик», «виталику», …),
/// for recognizers that accept hints (ADR 0030).
#[must_use]
pub fn russian_name_forms(contact_names: &[String]) -> Vec<String> {
    let forms: BTreeSet<String> = contact_names
        .iter()
        .flat_map(|name| name_forms(name))
        .collect();
    forms.into_iter().collect()
}

/// The Russian spoken forms of one contact name: lowercase words, Latin letters
/// transliterated, the common case endings added («Vitalik» → «виталик», «виталику», …).
fn name_forms(name: &str) -> Vec<String> {
    let mut forms = Vec::new();
    for word in name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '.')
        .map(str::to_lowercase)
        .filter(|word| {
            !word.is_empty()
                && word.chars().count() <= MAX_NAME_WORD_CHARS
                && word.chars().all(char::is_alphabetic)
        })
    {
        let word = if word.chars().all(|c| c.is_ascii_lowercase()) {
            transliterate(&word)
        } else {
            word
        };
        if word.chars().all(|c| ('а'..='я').contains(&c) || c == 'ё') {
            forms.extend(russian_cases(&word));
        }
    }
    forms
}

/// Latin letters to Cyrillic, as a Russian speaker would read a name.
fn transliterate(word: &str) -> String {
    const PAIRS: &[(&str, &str)] = &[
        ("shch", "щ"),
        ("sh", "ш"),
        ("ch", "ч"),
        ("zh", "ж"),
        ("kh", "х"),
        ("ts", "ц"),
        ("ya", "я"),
        ("yu", "ю"),
        ("yo", "ё"),
        ("ye", "е"),
        ("ph", "ф"),
        ("th", "т"),
    ];
    const SINGLE: &[(char, &str)] = &[
        ('a', "а"),
        ('b', "б"),
        ('c', "к"),
        ('d', "д"),
        ('e', "е"),
        ('f', "ф"),
        ('g', "г"),
        ('h', "х"),
        ('i', "и"),
        ('j', "дж"),
        ('k', "к"),
        ('l', "л"),
        ('m', "м"),
        ('n', "н"),
        ('o', "о"),
        ('p', "п"),
        ('q', "к"),
        ('r', "р"),
        ('s', "с"),
        ('t', "т"),
        ('u', "у"),
        ('v', "в"),
        ('w', "в"),
        ('x', "кс"),
        ('y', "и"),
        ('z', "з"),
    ];
    let mut out = String::new();
    let mut rest = word;
    'outer: while let Some(first) = rest.chars().next() {
        for (latin, cyrillic) in PAIRS {
            if let Some(after) = rest.strip_prefix(latin) {
                out.push_str(cyrillic);
                rest = after;
                continue 'outer;
            }
        }
        if let Some((_, cyrillic)) = SINGLE.iter().find(|(latin, _)| *latin == first) {
            out.push_str(cyrillic);
        }
        rest = &rest[first.len_utf8()..];
    }
    out
}

/// The nominative and the cases a command uses («кому», «кого», «кем»).
fn russian_cases(word: &str) -> Vec<String> {
    let Some(last) = word.chars().last() else {
        return Vec::new();
    };
    let stem: String = {
        let mut chars = word.chars();
        chars.next_back();
        chars.as_str().to_owned()
    };
    let endings: &[&str] = match last {
        'а' => &["а", "ы", "и", "е", "у", "ой"],
        'я' => &["я", "и", "е", "ю", "ей"],
        'й' => &["й", "я", "ю", "ем", "е"],
        'ь' => &["ь", "я", "ю", "ем", "е", "и"],
        'о' | 'е' | 'ё' | 'и' | 'у' | 'ы' | 'э' | 'ю' => return vec![word.to_owned()],
        _ => {
            return ["", "а", "у", "ом", "е"]
                .iter()
                .map(|ending| format!("{word}{ending}"))
                .collect()
        }
    };
    endings
        .iter()
        .map(|ending| format!("{stem}{ending}"))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::{is_number_word, Language, Vocabulary, UNKNOWN};

    #[test]
    fn the_language_comes_from_the_model_folder() {
        assert_eq!(
            Language::of_model("vosk-model-small-ru-0.22"),
            Some(Language::Russian)
        );
        assert_eq!(
            Language::of_model("vosk-model-small-en-us-0.15"),
            Some(Language::English)
        );
        assert_eq!(Language::of_model("vosk-model-small-de-0.15"), None);
    }

    #[test]
    fn a_latin_contact_is_heard_in_russian_cases_and_is_critical() {
        let vocabulary = Vocabulary::russian(&["Vitalik Buterin".to_owned()]);
        let grammar = vocabulary.grammar();
        for form in ["виталик", "виталику", "виталика", "виталиком", "бутерину"]
        {
            assert!(grammar.contains(&form), "{form}");
            assert!(vocabulary.is_critical(form), "{form}");
        }
        assert!(grammar.contains(&UNKNOWN));
        assert!(grammar.contains(&"переведи"));
        assert!(vocabulary.is_critical("ноль"));
        assert!(!vocabulary.is_critical("переведи"));
        assert!(!vocabulary.is_critical("эфир"));
    }

    #[test]
    fn cyrillic_names_get_their_own_endings() {
        let vocabulary = Vocabulary::russian(&[
            "Маша".to_owned(),
            "Андрей".to_owned(),
            "Игорь".to_owned(),
            "0xabc".to_owned(),
        ]);
        assert!(!vocabulary.grammar().iter().any(|word| word.contains("0x")));
        for form in ["маше", "машу", "андрею", "андрея", "игорю", "игорем"]
        {
            assert!(vocabulary.is_critical(form), "{form}");
        }
    }

    #[test]
    fn number_words_are_per_language_and_articles_are_not_numbers() {
        assert!(is_number_word(Language::English, "point"));
        assert!(is_number_word(Language::English, "zero"));
        assert!(!is_number_word(Language::English, "a"));
        assert!(!is_number_word(Language::English, "and"));
        assert!(is_number_word(Language::Russian, "сотовый"));
        assert!(is_number_word(Language::Russian, "десятку"));
        assert!(!is_number_word(Language::Russian, "ten"));
        assert_eq!(super::canonical_number("сотовый"), "сотую");
        assert_eq!(super::canonical_number("пять"), "пять");
        let english = Vocabulary::for_language(Language::English, &["Vitalik".to_owned()]);
        assert!(!english.may_replace_text());
        assert!(english.grammar().contains(&"point"));
        assert!(!english.grammar().contains(&"vitalik"));
        assert!(Vocabulary::russian(&[]).may_replace_text());
        assert!(english.carries_command("dollars") && english.carries_command("five"));
        assert!(!english.carries_command("video") && !english.carries_command("do"));
        let russian = Vocabulary::russian(&["Vitalik".to_owned()]);
        assert!(russian.carries_command("переведи") && !russian.carries_command("на"));
        assert!(!russian.carries_command("виталику"));
    }
}
