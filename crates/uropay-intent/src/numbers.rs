//! Russian and English number words → digits, on the user's Mac, before any text leaves it.
//!
//! The offline recognizer writes numbers as words: «переведи виталику десять долларов»,
//! «ноль целых одну десятую». This turns them into digits («10», «0.1») so that
//!
//! 1. Gemini reads an unambiguous number instead of guessing one from words, and
//! 2. the amount it returns can be checked against digits that were made **locally**
//!    ([`crate::amount_agrees_with_transcript`]): two independent readings of the command.
//!
//! Deterministic and small on purpose: whole numbers up to the millions in every case form,
//! «X целых Y десятых/сотых/тысячных…», «ноль ноль пять» (0.05), «X с половиной» (X.5),
//! «полтора / полторы»; in English «twenty five», «two hundred», «zero point zero one»,
//! «three and a half». Anything it does not recognize
//! is left as it was. A run of number words that cannot be one number («два три») becomes two
//! numbers, never their sum.

/// Rewrites every Russian or English number in `text` with digits; other words are kept as they are.
/// Words are separated by single spaces in the result.
#[must_use]
pub fn digits(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut index = 0;
    while index < words.len() {
        match number_at(&words, index) {
            Some((value, used)) => {
                out.push(value);
                index += used;
            }
            None => {
                out.push(words[index].to_owned());
                index += 1;
            }
        }
    }
    out.join(" ")
}

/// The number that starts at `words[start]`, as digits, and how many words it took.
fn number_at(words: &[&str], start: usize) -> Option<(String, usize)> {
    let first = normalize(words[start]);
    if let Some(half) = one_and_a_half(&first) {
        return Some((half.to_owned(), 1));
    }
    let (whole, used) = integer_at(words, start)?;
    let after = start + used;

    // «ноль ноль пять» = 0.05, «ноль пять» = 0.5: a leading «ноль» followed by more number
    // words (and not by «целых») reads as decimal places.
    if whole == 0 && used == 1 {
        let mut zeros = 0;
        while words
            .get(after + zeros)
            .is_some_and(|word| matches!(normalize(word).as_str(), "ноль" | "нуль"))
        {
            zeros += 1;
        }
        let next = after + zeros;
        let fraction_follows = words
            .get(next)
            .is_some_and(|word| !WHOLE_WORDS.contains(&normalize(word).as_str()));
        if fraction_follows {
            if let Some((digits, digits_used)) = integer_at(words, next) {
                if digits > 0 {
                    let text = format!("0.{}{digits}", "0".repeat(zeros));
                    return Some((text, 1 + zeros + digits_used));
                }
            }
        }
    }

    // «zero point zero one» = 0.01: each word after «point» is one digit.
    if words
        .get(after)
        .is_some_and(|word| normalize(word) == "point")
    {
        let places: String = words[after + 1..]
            .iter()
            .map_while(|word| single_digit(&normalize(word)))
            .collect();
        if !places.is_empty() {
            let count = places.len();
            return Some((format!("{whole}.{places}"), used + 1 + count));
        }
    }

    // «three and a half» = 3.5.
    if words
        .get(after)
        .is_some_and(|word| normalize(word) == "and")
        && words
            .get(after + 1)
            .is_some_and(|word| normalize(word) == "a")
        && words
            .get(after + 2)
            .is_some_and(|word| normalize(word) == "half")
    {
        return Some((format!("{whole}.5"), used + 3));
    }

    // «три с половиной» = 3.5.
    if words.get(after).is_some_and(|word| normalize(word) == "с")
        && words
            .get(after + 1)
            .is_some_and(|word| normalize(word) == "половиной")
    {
        return Some((format!("{whole}.5"), used + 2));
    }

    // «X целых Y десятых»: the fraction needs both the word «целых» and a denominator.
    if let Some(word) = words.get(after) {
        if WHOLE_WORDS.contains(&normalize(word).as_str()) {
            if let Some((fraction, fraction_used)) = integer_at(words, after + 1) {
                if let Some(places) = words
                    .get(after + 1 + fraction_used)
                    .and_then(|word| denominator(&normalize(word)))
                {
                    if fraction < 10u64.pow(places) {
                        let text = format!(
                            "{whole}.{fraction:0width$}",
                            width = usize::try_from(places).unwrap_or(1)
                        );
                        return Some((text, used + 1 + fraction_used + 1));
                    }
                }
            }
        }
    }
    Some((whole.to_string(), used))
}

/// A whole number from consecutive number words; `None` if `words[start]` is not one.
fn integer_at(words: &[&str], start: usize) -> Option<(u64, usize)> {
    let mut total: u64 = 0;
    let mut group: u64 = 0;
    // Rank of the last word in the current group: 3 hundreds, 2 tens, 1 units/teens.
    // A word may only follow a strictly higher rank, so «двадцать пять» is one number and
    // «два три» is two.
    let mut last_rank = u8::MAX;
    let mut used = 0;
    let mut seen = false;

    for word in &words[start..] {
        let word = normalize(word);
        if let Some((value, rank)) = small(&word) {
            if rank >= last_rank {
                break;
            }
            group += value;
            last_rank = rank;
        } else if word == "hundred" || word == "hundreds" {
            // English hundreds are «two hundred», not one word: multiply what came before.
            if last_rank <= 1 || group == 0 {
                group = if group == 0 { 100 } else { group * 100 };
                last_rank = 3;
            } else {
                break;
            }
        } else if let Some(scale) = scale(&word) {
            // «тысяча» alone is one thousand; a scale must be larger than what is collected.
            if total != 0 && total < scale {
                break;
            }
            let multiplier = if group == 0 { 1 } else { group };
            total += multiplier * scale;
            group = 0;
            last_rank = u8::MAX;
        } else {
            break;
        }
        seen = true;
        used += 1;
    }
    seen.then_some((total + group, used))
}

fn normalize(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
        .replace('ё', "е")
}

/// Units, teens, tens and hundreds with their rank, in the case forms speech uses.
fn small(word: &str) -> Option<(u64, u8)> {
    let value = match word {
        "ноль" | "нуль" | "ноля" | "нуля" => return Some((0, 1)),
        "один" | "одна" | "одну" | "одно" | "одного" | "одной" | "одним" | "одному" => {
            1
        }
        "два" | "две" | "двух" | "двум" | "двумя" => 2,
        "три" | "трех" | "трем" | "тремя" => 3,
        "четыре" | "четырех" | "четырем" | "четырьмя" => 4,
        "пять" | "пяти" | "пятью" => 5,
        "шесть" | "шести" | "шестью" => 6,
        "семь" | "семи" | "семью" => 7,
        "восемь" | "восьми" | "восемью" => 8,
        "девять" | "девяти" | "девятью" => 9,
        "десять" | "десяти" | "десятью" => return Some((10, 1)),
        "одиннадцать" | "одиннадцати" => return Some((11, 1)),
        "двенадцать" | "двенадцати" => return Some((12, 1)),
        "тринадцать" | "тринадцати" => return Some((13, 1)),
        "четырнадцать" | "четырнадцати" => return Some((14, 1)),
        "пятнадцать" | "пятнадцати" => return Some((15, 1)),
        "шестнадцать" | "шестнадцати" => return Some((16, 1)),
        "семнадцать" | "семнадцати" => return Some((17, 1)),
        "восемнадцать" | "восемнадцати" => return Some((18, 1)),
        "девятнадцать" | "девятнадцати" => return Some((19, 1)),
        "двадцать" | "двадцати" => return Some((20, 2)),
        "тридцать" | "тридцати" => return Some((30, 2)),
        "сорок" | "сорока" => return Some((40, 2)),
        "пятьдесят" | "пятидесяти" => return Some((50, 2)),
        "шестьдесят" | "шестидесяти" => return Some((60, 2)),
        "семьдесят" | "семидесяти" => return Some((70, 2)),
        "восемьдесят" | "восьмидесяти" => return Some((80, 2)),
        "девяносто" | "девяноста" => return Some((90, 2)),
        "сто" | "ста" => return Some((100, 3)),
        "двести" | "двухсот" => return Some((200, 3)),
        "триста" | "трехсот" => return Some((300, 3)),
        "четыреста" | "четырехсот" => return Some((400, 3)),
        "пятьсот" | "пятисот" => return Some((500, 3)),
        "шестьсот" | "шестисот" => return Some((600, 3)),
        "семьсот" | "семисот" => return Some((700, 3)),
        "восемьсот" | "восьмисот" => return Some((800, 3)),
        "девятьсот" | "девятисот" => return Some((900, 3)),
        "zero" => return Some((0, 1)),
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => return Some((10, 1)),
        "eleven" => return Some((11, 1)),
        "twelve" => return Some((12, 1)),
        "thirteen" => return Some((13, 1)),
        "fourteen" => return Some((14, 1)),
        "fifteen" => return Some((15, 1)),
        "sixteen" => return Some((16, 1)),
        "seventeen" => return Some((17, 1)),
        "eighteen" => return Some((18, 1)),
        "nineteen" => return Some((19, 1)),
        "twenty" => return Some((20, 2)),
        "thirty" => return Some((30, 2)),
        "forty" => return Some((40, 2)),
        "fifty" => return Some((50, 2)),
        "sixty" => return Some((60, 2)),
        "seventy" => return Some((70, 2)),
        "eighty" => return Some((80, 2)),
        "ninety" => return Some((90, 2)),
        _ => return None,
    };
    Some((value, 1))
}

fn scale(word: &str) -> Option<u64> {
    match word {
        "тысяча" | "тысячи" | "тысяч" | "тысячу" | "тысячей" => {
            Some(1_000)
        }
        "миллион" | "миллиона" | "миллионов" => Some(1_000_000),
        "thousand" | "thousands" => Some(1_000),
        "million" | "millions" => Some(1_000_000),
        _ => None,
    }
}

/// «целых» and its forms.
const WHOLE_WORDS: [&str; 3] = ["целых", "целая", "целую"];

/// Decimal places of a fraction word: «десятых» 1, «сотых» 2, «тысячных» 3, …
fn denominator(word: &str) -> Option<u32> {
    let stems = [
        ("десят", 1),
        ("сот", 2),
        ("тысячн", 3),
        ("десятитысячн", 4),
        ("стотысячн", 5),
        ("миллионн", 6),
    ];
    // «сотовый» is how the small recognizer often hears «сотую»; this is consulted only right
    // after «X целых Y», where no other meaning fits.
    if matches!(word, "сотовый" | "сотовой" | "сотовых") {
        return Some(2);
    }
    let endings = ["ая", "ую", "ых", "ой", "ый"];
    let mut best = None;
    for (stem, places) in stems {
        if let Some(ending) = word.strip_prefix(stem) {
            if endings.contains(&ending) {
                best = Some(places);
            }
        }
    }
    best
}

/// One digit after «point»: «zero» … «nine» (and «oh»).
fn single_digit(word: &str) -> Option<char> {
    if word == "oh" {
        return Some('0');
    }
    match small(word) {
        Some((value, 1)) if value < 10 => char::from_digit(u32::try_from(value).ok()?, 10),
        _ => None,
    }
}

fn one_and_a_half(word: &str) -> Option<&'static str> {
    matches!(word, "полтора" | "полторы" | "полутора").then_some("1.5")
}

/// Rewrites how a dictation engine writes amounts into the plain form [`digits`] produces
/// (ADR 0030). Apple's recognizer writes «$10», «10 $», «$.50», «0,50 $», «3,5»; «ноль ноль
/// пять» as «005»; «одну тысячную» as «одну 1000-ю».
///
/// - an ordinal «10-ю» / «100-х» / «1000-ю» becomes its word, so [`digits`] can read
///   «ноль целых одну тысячную»;
/// - «$X», «X $» and «$.X» become «X dollars» («0.X dollars»);
/// - a decimal comma becomes a dot;
/// - «1 dollar.50» becomes «1 dollar 50» (read as 1.50 by the amount check);
/// - a fraction «2 1/2», «1/2», «3/4» becomes «2.5», «0.5», «0.75» (ADR 0031);
/// - «0.02e» becomes «0.02 ether»;
/// - a number with leading zeros is read the way it was said: «005» → «0.05», «001» →
///   «0.01» («ноль ноль один»), never 5 or 1.
///
/// Runs [`digits`] at the end, so number words left in the text are converted too.
#[must_use]
pub fn normalize_dictation(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for raw in text.split_whitespace() {
        let lower = raw.to_lowercase();
        let word = lower.trim_matches(|c: char| matches!(c, ',' | ';' | '!' | '?' | '«' | '»'));
        let word = word.trim_end_matches('.');
        if let Some(ordinal) = ordinal_word(word) {
            words.push(ordinal.to_owned());
            continue;
        }
        if let Some((unit, cents)) = word.split_once('.') {
            if is_unit(unit) && !cents.is_empty() && cents.bytes().all(|b| b.is_ascii_digit()) {
                words.push(unit.to_owned());
                words.push(cents.to_owned());
                continue;
            }
        }
        // «изер», «исер», «either», «0.01 зира»: ether as it is said or misheard (ADR 0035).
        let after_amount = words.last().is_some_and(|last| is_amount(last));
        if let Some(ether) = ether_word(word, after_amount) {
            words.push(ether);
            continue;
        }
        // «0.02 e4 dollars»: «ether for» heard as «e4».
        if word == "e4" && words.last().is_some_and(|last| is_amount(last)) {
            words.push("ether".to_owned());
            words.push("for".to_owned());
            continue;
        }
        // «0.02e»: Apple writes «ether» as «e» after a number.
        if let Some(amount) = word.strip_suffix('e').filter(|amount| is_amount(amount)) {
            words.push(plain_amount(amount));
            words.push("ether".to_owned());
            continue;
        }
        if let Some(fraction) = fraction(word) {
            match words.last_mut() {
                Some(whole) if !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) => {
                    *whole = format!("{whole}{fraction}");
                }
                _ => words.push(format!("0{fraction}")),
            }
            continue;
        }
        if word == "$" {
            if words.last().is_some_and(|last| is_amount(last)) {
                words.push("dollars".to_owned());
            }
            continue;
        }
        if let Some(amount) = word.strip_prefix('$') {
            let amount = if amount.starts_with('.') {
                format!("0{amount}")
            } else {
                amount.to_owned()
            };
            words.push(plain_amount(&amount));
            words.push("dollars".to_owned());
            continue;
        }
        words.push(plain_amount(word));
    }
    // «ether 4 dollars»: «for» between the token sold and the one received, never a second
    // amount (ADR 0034).
    for index in 1..words.len().saturating_sub(1) {
        let ether_before = matches!(words[index - 1].as_str(), "ether" | "either" | "eth");
        let dollars_after = ["dollar", "usdc", "buck"]
            .iter()
            .any(|unit| words[index + 1].starts_with(unit));
        if words[index] == "4" && ether_before && dollars_after {
            words[index] = "for".to_owned();
        }
    }
    digits(&words.join(" "))
}

/// «ether» / «эфир» for a word that is ether said another way or misheard; the Russian
/// ending is kept («изера» → «эфира»). The shortest, most ambiguous forms count only right
/// after a number («0.01 зира», «0.01 eater»), where only a token can stand. `None`: any
/// other word, left as it is.
fn ether_word(word: &str, after_amount: bool) -> Option<String> {
    const RUSSIAN_STEMS: [&str; 12] = [
        "изер",
        "исер",
        "изэр",
        "исэр",
        "эзер",
        "эсер",
        "айзер",
        "изир",
        "ифир",
        "эфер",
        "этер",
        "етер",
    ];
    const RUSSIAN_AFTER_AMOUNT: [&str; 3] = ["зир", "зер", "фир"];
    const ENGLISH: [&str; 7] = [
        "either", "eather", "aether", "eether", "ither", "eithers", "ethers",
    ];
    const ENGLISH_AFTER_AMOUNT: [&str; 3] = ["eater", "eaters", "eth's"];
    if ENGLISH.contains(&word) || (after_amount && ENGLISH_AFTER_AMOUNT.contains(&word)) {
        return Some("ether".to_owned());
    }
    let short: &[&str] = if after_amount {
        &RUSSIAN_AFTER_AMOUNT
    } else {
        &[]
    };
    RUSSIAN_STEMS.iter().chain(short).find_map(|stem| {
        let ending = word.strip_prefix(stem)?;
        // Only a case ending may follow: «изера», «исером», never a longer word.
        (ending.chars().count() <= 2 && ending.chars().all(|c| "аеуоыяим".contains(c)))
            .then(|| format!("эфир{ending}"))
    })
}

fn is_unit(word: &str) -> bool {
    matches!(
        word,
        "dollar" | "dollars" | "buck" | "bucks" | "доллар" | "доллара" | "долларов"
    )
}

/// The decimal part a written fraction adds: «1/2» → «.5».
fn fraction(word: &str) -> Option<&'static str> {
    Some(match word {
        "1/2" | "½" => ".5",
        "1/4" | "¼" => ".25",
        "3/4" | "¾" => ".75",
        _ => return None,
    })
}

fn ordinal_word(word: &str) -> Option<&'static str> {
    Some(match word {
        "10-ю" | "10-я" => "десятую",
        "10-х" => "десятых",
        "100-ю" | "100-я" => "сотую",
        "100-х" => "сотых",
        "1000-ю" | "1000-я" => "тысячную",
        "1000-х" => "тысячных",
        _ => return None,
    })
}

fn is_amount(word: &str) -> bool {
    word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// «0,50» → «0.50»; «005» → «0.05». Anything else unchanged.
fn plain_amount(word: &str) -> String {
    let word = if word.bytes().all(|b| b.is_ascii_digit() || b == b',')
        && word.bytes().filter(|&b| b == b',').count() == 1
        && !word.starts_with(',')
        && !word.ends_with(',')
    {
        word.replace(',', ".")
    } else {
        word.to_owned()
    };
    if word.len() >= 2 && word.starts_with('0') && word.bytes().all(|b| b.is_ascii_digit()) {
        return format!("0.{}", &word[1..]);
    }
    word
}

#[cfg(test)]
mod tests {
    use super::{digits, normalize_dictation};

    #[test]
    fn ether_said_or_misheard_becomes_ether() {
        assert_eq!(
            normalize_dictation("продай 0.01 изера"),
            "продай 0.01 эфира"
        );
        assert_eq!(
            normalize_dictation("свапни 1 доллар на исер"),
            "свапни 1 доллар на эфир"
        );
        assert_eq!(
            normalize_dictation("поменяй изер на 5 долларов"),
            "поменяй эфир на 5 долларов"
        );
        assert_eq!(normalize_dictation("заплати исером"), "заплати эфиром");
        assert_eq!(normalize_dictation("продай 0.01 зира"), "продай 0.01 эфира");
        assert_eq!(
            normalize_dictation("swap 1 dollar to either"),
            "swap 1 dollar to ether"
        );
        assert_eq!(normalize_dictation("sell 0.01 eater"), "sell 0.01 ether");
        // Short forms only after a number; longer words and names stay.
        assert_eq!(normalize_dictation("зира"), "зира");
        assert_eq!(normalize_dictation("eater"), "eater");
        assert_eq!(normalize_dictation("отправь изерову"), "отправь изерову");
        assert_eq!(
            normalize_dictation("send esther 1 dollar"),
            "send esther 1 dollar"
        );
    }

    #[test]
    fn dictated_amounts_read_as_they_were_said() {
        assert_eq!(
            normalize_dictation("Send $10 to Vitalik"),
            "send 10 dollars to vitalik"
        );
        assert_eq!(
            normalize_dictation("Send Vitali $.50"),
            "send vitali 0.50 dollars"
        );
        assert_eq!(
            normalize_dictation("send 1 dollar.50 to vitalik"),
            "send 1 dollar 50 to vitalik"
        );
        assert_eq!(
            normalize_dictation("sent 2 1/2 dollars to vitalik"),
            "sent 2.5 dollars to vitalik"
        );
        assert_eq!(normalize_dictation("send 3/4 dollars"), "send 0.75 dollars");
        assert_eq!(
            normalize_dictation("cell 0.02 e4 dollars"),
            "cell 0.02 ether for dollars"
        );
        assert_eq!(
            normalize_dictation("so 0.0 to ether 4 dollars"),
            "so 0.0 to ether for dollars"
        );
        // «4 dollars» elsewhere stays an amount.
        assert_eq!(normalize_dictation("send 4 dollars"), "send 4 dollars");
        assert_eq!(
            normalize_dictation("cell 0.02e for dollars"),
            "cell 0.02 ether for dollars"
        );
        assert_eq!(
            normalize_dictation("Swap $0.1 to ether"),
            "swap 0.1 dollars to ether"
        );
        assert_eq!(
            normalize_dictation("Переведи Виталику 10 $"),
            "переведи виталику 10 dollars"
        );
        assert_eq!(
            normalize_dictation("Переведи Виталику 0,50 $"),
            "переведи виталику 0.50 dollars"
        );
        assert_eq!(
            normalize_dictation("Переведи Виталику 3,5 доллара"),
            "переведи виталику 3.5 доллара"
        );
        assert_eq!(
            normalize_dictation("Отправь Виталику 005 эфира"),
            "отправь виталику 0.05 эфира"
        );
        assert_eq!(
            normalize_dictation("Переведи Виталику 001 эр"),
            "переведи виталику 0.01 эр"
        );
        assert_eq!(
            normalize_dictation("Поменяй ноль целых одну 1000-ю эфира на доллары"),
            "поменяй 0.001 эфира на доллары"
        );
        assert_eq!(
            normalize_dictation("Send one and a half dollars"),
            "send 1.5 dollars"
        );
        // A lone «$» with nothing before it is dropped, not turned into an amount.
        assert_eq!(normalize_dictation("show $ balance"), "show balance");
        assert_eq!(
            normalize_dictation("Send 0.018 to Vitalik"),
            "send 0.018 to vitalik"
        );
    }

    #[test]
    fn whole_numbers_in_every_case_form() {
        assert_eq!(
            digits("переведи виталику десять долларов"),
            "переведи виталику 10 долларов"
        );
        assert_eq!(
            digits("скинь маше двадцать пять баксов"),
            "скинь маше 25 баксов"
        );
        assert_eq!(digits("отправь сто пятьдесят usdc"), "отправь 150 usdc");
        assert_eq!(digits("две тысячи триста"), "2300");
        assert_eq!(digits("тысячу долларов"), "1000 долларов");
        assert_eq!(digits("одну тысячу двести один"), "1201");
        assert_eq!(digits("пятидесяти центов"), "50 центов");
    }

    #[test]
    fn decimal_fractions_keep_their_places() {
        assert_eq!(
            digits("свапни ноль целых одну десятую доллара на эфир"),
            "свапни 0.1 доллара на эфир"
        );
        assert_eq!(
            digits("продай ноль целых одну сотую эфира"),
            "продай 0.01 эфира"
        );
        assert_eq!(digits("ноль целых пять сотых"), "0.05");
        assert_eq!(digits("два целых двадцать пять сотых"), "2.25");
        assert_eq!(digits("ноль целых одна тысячная"), "0.001");
        assert_eq!(digits("полтора доллара"), "1.5 доллара");
        assert_eq!(digits("три с половиной доллара"), "3.5 доллара");
        assert_eq!(digits("ноль ноль пять эфира"), "0.05 эфира");
        assert_eq!(digits("ноль пять"), "0.5");
        assert_eq!(digits("ноль один доллара"), "0.1 доллара");
        // How the small recognizer hears «сотую».
        assert_eq!(digits("ноль целых одну сотовый эфира"), "0.01 эфира");
        assert_eq!(digits("ноль"), "0");
    }

    #[test]
    fn english_numbers_too() {
        assert_eq!(
            digits("send ten dollars to vitalik"),
            "send 10 dollars to vitalik"
        );
        assert_eq!(
            digits("swap zero point one dollars to ether"),
            "swap 0.1 dollars to ether"
        );
        assert_eq!(digits("sell zero point zero one ether"), "sell 0.01 ether");
        assert_eq!(digits("twenty five bucks"), "25 bucks");
        assert_eq!(digits("two hundred and five"), "200 and 5");
        assert_eq!(digits("two hundred five"), "205");
        assert_eq!(digits("one hundred twenty three"), "123");
        assert_eq!(digits("three and a half dollars"), "3.5 dollars");
        assert_eq!(digits("two thousand"), "2000");
        assert_eq!(digits("fifty cents"), "50 cents");
        assert_eq!(digits("show my balance"), "show my balance");
        // «point» with no digit after it is a word.
        assert_eq!(digits("one point"), "1 point");
        assert_eq!(digits("zero point oh five"), "0.05");
        assert_eq!(digits("oh send ten"), "oh send 10");
    }

    #[test]
    fn what_cannot_be_one_number_stays_apart_and_other_words_stay() {
        assert_eq!(digits("два три"), "2 3");
        assert_eq!(digits("двадцать тридцать"), "20 30");
        assert_eq!(digits("покажи баланс"), "покажи баланс");
        // «целых» without a denominator is not a fraction: the number stays whole.
        assert_eq!(digits("пять целых"), "5 целых");
        // A fraction that does not fit its places is not invented.
        assert_eq!(
            digits("ноль целых двенадцать десятых"),
            "0 целых 12 десятых"
        );
        assert_eq!(digits("1 доллар 20 центов"), "1 доллар 20 центов");
        assert_eq!(digits(""), "");
    }
}
