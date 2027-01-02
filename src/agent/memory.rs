use super::store::memory_text;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const NOTICE: &str = r#"Does the user's request itself say who or what one of their names means (X is Y, X (Y), "X" means Y), or ask to remember something? Then add as the first line of this reply: remember "X" "Y", Y being only the exact words of the request for it, nothing added. If it does not, or only asks whether it is so, do not write remember."#;
pub(super) const HABIT_NOTICE: &str = r#"Newest message of the user: is it only about this request, or does it also say how they want every request here done? Only this request (what, which, how many, from when, this time): write no habit. Every request (I only…, I never…, I like…, a complaint about your choice or answer, the same wish again): the first line of this reply is habit "…", with the words of that message that say it, copied exactly, not translated or reworded, without the part about this one request."#;
pub(super) const OFFER_NOTICE: &str = r#"Before done: compare the name the user wrote for the person, account or thing with its name on the screen. If they differ because the user used a nickname or short name, the first line of this reply is: remember "name as the user wrote it" "name on the screen". If they are the same, or it is unsure, do not write remember."#;

#[derive(Default)]
pub(super) struct Instructions {
    pub facts: String,
    pub habits: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Offer {
    pub id: String,
    pub app: String,
    pub app_name: String,
    pub name: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Change {
    pub id: String,
    pub app: String,
    pub app_name: String,
    pub name: String,
    pub value: String,
    pub updated: u64,
    pub previous: Option<String>,
    pub undone: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Failure {
    MemoryLimit,
    HabitLimit,
    MemoryIo,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct History {
    pub answers: BTreeSet<usize>,
    pub saves: usize,
    // A retry of the same explanation must not reverse a manual change or undo.
    pub handled: BTreeSet<(String, String, usize)>,
    pub seen: BTreeMap<String, BTreeMap<String, usize>>,
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub name: String,
    pub value: String,
    pub source: usize,
    pub offer: bool,
}

pub(super) struct Write {
    pub app: String,
    pub candidate: Candidate,
    pub handled: bool,
    pub seen: bool,
    pub at_limit: bool,
}

pub(super) enum Outcome {
    Saved(Change),
    Offered(Offer),
    Already,
    Refused(&'static str),
    Failed(Failure),
}

const MISSING: &str = "use the user's own words in one message or answer of at most 500 characters";
const LENGTH: &str = "invalid characters or length";
const SECRET: &str = "possibly sensitive information";
const UNCERTAIN: &str = "a question or denial";
const WRAPPERS: &str = "\"'“”‘’()（）[]【】{}《》〈〉「」『』";
const QUOTES: &str = "\"'“”‘’「」『』";

pub(super) fn key(name: &str, value: &str) -> String {
    if !name.is_empty() {
        return name.to_lowercase();
    }
    let words = value.trim_matches(|c: char| {
        c.is_whitespace()
            || c.is_ascii_punctuation()
            || WRAPPERS.contains(c)
            || "，。、；：！？…—～".contains(c)
    });
    // NUL cannot appear in a name, including keys in older task histories.
    let mut key = String::from("\0");
    key.extend(words.to_lowercase().chars().filter(|c| !c.is_whitespace()));
    key
}

fn bare(text: &str) -> &str {
    let wrapper = |c: char| c.is_whitespace() || WRAPPERS.contains(c);
    text.trim_matches(wrapper)
        .trim_start_matches('@')
        .trim_matches(wrapper)
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// Walk the original string so even case mappings of different lengths retain the user's spelling.
pub(super) fn occurrences<'a>(
    text: &'a str,
    key: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
    text.char_indices().filter_map(move |(start, first)| {
        let before = &text[..start];
        if word(first) && before.ends_with(word) {
            return None;
        }
        let mut rest = key;
        for (i, c) in text[start..].char_indices() {
            for folded in c.to_lowercase() {
                rest = rest.strip_prefix(folded)?;
            }
            if rest.is_empty() {
                let end = start + i + c.len_utf8();
                let after = &text[end..];
                if word(c) && after.starts_with(word) {
                    return None;
                }
                let start = start - usize::from(before.ends_with('@'));
                return Some((&text[..start], &text[start..end], after));
            }
        }
        None
    })
}

pub(super) fn sensitive(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "密码",
        "口令",
        "验证码",
        "校验码",
        "密钥",
        "身份证",
        "银行卡",
        "卡号",
        "password",
        "passcode",
        "token",
        "secret",
        "api key",
    ]
    .iter()
    .any(|key| lower.contains(key))
        || ["cvv", "pin", "otp"]
            .iter()
            .any(|key| occurrences(&lower, key).next().is_some())
}

pub(super) fn looks_secret(value: &str) -> bool {
    value
        .split(|c: char| !c.is_ascii_digit() && c != ' ')
        .any(|part| (13..=19).contains(&part.bytes().filter(u8::is_ascii_digit).count()))
        || occurrences(value, "sk-").next().is_some()
        || value
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| {
                part.len() >= 16
                    && part.bytes().any(|c| c.is_ascii_alphabetic())
                    && part.bytes().any(|c| c.is_ascii_digit())
            })
}

const PUNCTUATION: &[char] = &['，', ',', '。', '.', '；', ';', '！', '!', '？', '?', '\n'];

fn clause(before: &str, word: &str, after: &str) -> String {
    let left = before.rsplit(PUNCTUATION).next().unwrap_or_default();
    let right = after.split(PUNCTUATION).next().unwrap_or_default();
    format!("{left}{word}{right}")
}

pub(super) fn check_habit<'a>(
    messages: impl Iterator<Item = &'a str>,
    words: &str,
) -> Result<Candidate, &'static str> {
    let (source, message) = messages.enumerate().last().ok_or(MISSING)?;
    if message.chars().take(501).count() > 500 {
        return Err(MISSING);
    }
    let quote = |c: char| QUOTES.contains(c);
    let ending = |c: char| c.is_whitespace() || "，,。.；;！!：:、…".contains(c);
    let words = words.trim_start().trim_end_matches(ending);
    let words = words
        .strip_prefix(quote)
        .and_then(|s| s.strip_suffix(quote))
        .map_or(words, |s| s.trim_start().trim_end_matches(ending));
    if words.trim_end_matches(quote).ends_with(['?', '？', '吗']) {
        return Err(UNCERTAIN);
    }
    let value = memory_text(words, 4..=200, "memory_value")
        .map_err(|_| LENGTH)?
        .to_lowercase();
    if sensitive(&value) || looks_secret(&value) {
        return Err(SECRET);
    }
    let text = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let (before, spelling, after) = occurrences(&text, &value).next().ok_or(MISSING)?;
    let context = clause(before, spelling, after);
    if sensitive(&context) || looks_secret(&context) {
        return Err(SECRET);
    }
    if after
        .trim_start_matches(|c: char| c.is_whitespace() || quote(c))
        .starts_with(['?', '？', '吗'])
    {
        return Err(UNCERTAIN);
    }
    Ok(Candidate {
        name: String::new(),
        value: memory_text(spelling, 4..=200, "memory_value").map_err(|_| LENGTH)?,
        source,
        offer: false,
    })
}

fn check_clause(name: &str, before: &str, value: &str, after: &str) -> Result<(), &'static str> {
    let clause = clause(before, value, after);
    if sensitive(&clause) {
        return Err(SECRET);
    }
    let prefix = before
        .trim_end_matches(|c: char| c.is_whitespace() || WRAPPERS.contains(c) || "：:".contains(c));
    let suffix =
        after.trim_start_matches(|c: char| c.is_whitespace() || "\"'”’）)]】}》〉」』".contains(c));
    let tail = after.trim_start_matches(|c: char| {
        c.is_whitespace() || WRAPPERS.contains(c) || PUNCTUATION.contains(&c)
    });
    let asks_about_pair = |between: &str| {
        (between.contains("是不是") || between.contains("是否"))
            && !between.contains(['。', '.', '！', '!', '？', '?'])
    };
    if occurrences(before, name).any(|(_, _, between)| asks_about_pair(between))
        || occurrences(after, name).any(|(between, _, _)| asks_about_pair(between))
        || prefix.ends_with("是否")
        || suffix.starts_with('吗')
        || ["对吗", "是吗", "对不对", "是吧"]
            .iter()
            .any(|s| tail.starts_with(s))
        || prefix.ends_with("不是")
        || prefix.ends_with("并非")
        || prefix
            .to_ascii_lowercase()
            .strip_suffix("not")
            .is_some_and(|s| !s.ends_with(word))
    {
        return Err(UNCERTAIN);
    }
    Ok(())
}

impl History {
    pub fn is_empty(&self) -> bool {
        self.answers.is_empty() && self.handled.is_empty() && self.seen.is_empty()
    }

    pub fn check<'a>(
        &self,
        messages: impl Iterator<Item = &'a str>,
        name: &str,
        meaning: &str,
    ) -> Result<Candidate, &'static str> {
        let name = memory_text(bare(name), 1..=40, "memory_name")
            .map_err(|_| LENGTH)?
            .to_lowercase();
        let value = memory_text(bare(meaning), 1..=200, "memory_value")
            .map_err(|_| LENGTH)?
            .to_lowercase();
        if name == value {
            return Err("name and meaning must differ");
        }
        if sensitive(&name) || sensitive(&value) || looks_secret(&value) {
            return Err(SECRET);
        }
        let mut previous = None;
        let mut typed = false;
        let mut found = Err(MISSING);
        for (source, message) in messages.enumerate() {
            let text = message.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut meanings = occurrences(&text, &value).peekable();
            typed |= meanings.peek().is_some();
            if message.chars().take(501).count() > 500 {
                continue;
            }
            if let Some((before, spelling, after)) = occurrences(&text, &name).next() {
                let private = sensitive(&clause(before, spelling, after));
                previous = Some((spelling.to_owned(), private, source));
            } else if !self.answers.contains(&source) {
                continue;
            }
            let Some((spelled_name, private, _)) = &previous else {
                continue;
            };
            for (before, spelling, after) in meanings {
                if *private {
                    found = Err(SECRET);
                    break;
                }
                found = check_clause(&name, before, spelling, after).and_then(|()| {
                    let title;
                    let spelling = if before.ends_with('《') && after.starts_with('》') {
                        title = format!("《{spelling}》");
                        &title
                    } else {
                        spelling
                    };
                    Ok(Candidate {
                        name: memory_text(spelled_name, 1..=40, "memory_name")
                            .map_err(|_| LENGTH)?,
                        value: memory_text(spelling, 1..=200, "memory_value")
                            .map_err(|_| LENGTH)?,
                        source,
                        offer: false,
                    })
                });
                if found.is_ok() {
                    break;
                }
            }
        }
        // Separate messages and pasted text can contain a denial or a secret.
        // Only a meaning absent from all user text can come from the screen.
        if typed {
            return found;
        }
        let (spelling, private, source) = previous.ok_or(MISSING)?;
        if private {
            return Err(SECRET);
        }
        Ok(Candidate {
            name: memory_text(&spelling, 1..=40, "memory_name").map_err(|_| LENGTH)?,
            value: memory_text(meaning, 1..=200, "memory_value").map_err(|_| LENGTH)?,
            source,
            offer: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(text: &str, name: &str, value: &str) -> Result<Candidate, &'static str> {
        History::default().check([text].into_iter(), name, value)
    }

    #[test]
    fn habits_copy_only_the_latest_message_with_its_own_spelling() {
        let request = "找本书，我只看高分的。";
        let messages = [request, "Try “I  only\tread BLÜE\nBooks!” this time"];
        let habit = check_habit(messages.into_iter(), " ‘i only read blüe  books.’ ").unwrap();
        assert!(habit.name.is_empty() && !habit.offer);
        assert_eq!(habit.source, 1);
        assert_eq!(habit.value, "I only read BLÜE Books");
        let quoted = "我只看“最新发布”";
        assert_eq!(
            check_habit([quoted].into_iter(), "「我只看“最新发布”」。")
                .unwrap()
                .value,
            quoted
        );
        for words in [
            "我只看高分的",
            "I prefer blue books",
            "我只读蓝色的书",
            "screen only",
            "I only read BLÜE Book",
        ] {
            assert_eq!(
                check_habit(messages.into_iter(), words).err(),
                Some(MISSING)
            );
        }
        let words = "字".repeat(200);
        let message = format!("{words}{}", " ".repeat(300));
        assert_eq!(
            check_habit([message.as_str()].into_iter(), &words)
                .unwrap()
                .value,
            words
        );
        assert_eq!(
            check_habit([format!("{message} ").as_str()].into_iter(), &words).err(),
            Some(MISSING)
        );
        for words in ["三字短", "abc\0def", "abcd\u{202e}", &"字".repeat(201)] {
            assert_eq!(check_habit([words].into_iter(), words).err(), Some(LENGTH));
        }
    }

    #[test]
    fn habits_refuse_questions_and_secrets_even_when_the_command_omits_the_clue() {
        for (message, words) in [
            ("我只要高分的吗", "我只要高分的吗"),
            ("我只要高分的吗？", "我只要高分的"),
            ("“我只要高分的？”", "我只要高分的"),
            ("I like this?", "I like this"),
            ("I like this.", "I like this?"),
        ] {
            assert_eq!(
                check_habit([message].into_iter(), words).err(),
                Some(UNCERTAIN)
            );
        }
        for (message, words) in [
            ("我的密码是蓝天白云", "蓝天白云"),
            ("I always use this password", "I always use this password"),
            ("I always use this 1234 5678 9012 34", "I always use this"),
            ("sk-foobar is my favorite", "my favorite"),
            ("I like ABCD1234efgh5678", "ABCD1234efgh5678"),
            ("My PIN, 1234", "My PIN, 1234"),
        ] {
            assert_eq!(
                check_habit([message].into_iter(), words).err(),
                Some(SECRET)
            );
        }
        let messages = ["密码别记，我只看高分的。找到合适的了吗？"];
        assert_eq!(
            check_habit(messages.into_iter(), "我只看高分的")
                .unwrap()
                .value,
            "我只看高分的"
        );
    }

    #[test]
    fn meanings_come_from_the_user_including_case_and_at_sign() {
        for (message, name, value, expected) in [
            (
                "去 B 站看下茄子哥（就是老番茄）最近发了什么视频",
                "茄子哥",
                "老番茄",
                "老番茄",
            ),
            (
                "茄子哥是老番茄，他最近发了什么视频？",
                "茄子哥",
                "老番茄",
                "老番茄",
            ),
            (
                "看下土豆姐（poteto）最近发了什么？",
                "土豆姐",
                "@poteto",
                "poteto",
            ),
            (
                "心动书就是《百年孤独》",
                "心动书",
                "百年孤独",
                "《百年孤独》",
            ),
            (
                "看下土豆姐（@PoTeTo）最近发了什么？",
                "“土豆姐”",
                "【poteto】",
                "@PoTeTo",
            ),
            (
                "My   shop is \"BlÜe\tBird\nStore\"",
                "my shop",
                "blüe bird store",
                "BlÜe Bird Store",
            ),
            (
                "土豆姐不是 poteto，是 poteto2",
                "土豆姐",
                "poteto2",
                "poteto2",
            ),
            ("密码不用记，土豆姐是 poteto", "土豆姐", "poteto", "poteto"),
        ] {
            let candidate = check(message, name, value).unwrap();
            assert!(!candidate.offer);
            assert_eq!(candidate.value, expected);
        }
        for other in [
            "potetotv",
            "poteto2",
            "poteto_tv",
            "123poteto",
            "_poteto",
            "xpoteto",
        ] {
            assert!(
                check(&format!("土豆姐是 {other}"), "土豆姐", "poteto")
                    .unwrap()
                    .offer
            );
            assert!(check(&format!("{other} 是土豆姐"), "poteto", "土豆姐").is_err());
        }
        assert!(check("土豆姐是 @poteto", "Poteto", "「@POTETO」").is_err());
    }

    #[test]
    fn only_a_missing_meaning_can_be_offered() {
        let history = History::default();
        let request = format!("看下何同学{}", " ".repeat(495));
        let offer = check(&request, "何同学", "老师好我叫何同学").unwrap();
        assert!(offer.offer);
        assert_eq!(offer.value, "老师好我叫何同学");
        assert!(check(&format!("{request} "), "何同学", "老师好我叫何同学").is_err());
        let offer = history
            .check(
                ["找她", "看下 @MyShop"].into_iter(),
                "myshop",
                " @Blue\tBird ",
            )
            .unwrap();
        assert!(offer.offer);
        assert_eq!(offer.source, 1);
        assert_eq!(offer.name, "@MyShop");
        assert_eq!(offer.value, "@Blue Bird");
        for (text, name, meaning) in [
            ("看下何同学", "另一个人", "账号"),
            ("看下何同学", "何同学", "@何同学"),
            ("查何同学的密码", "何同学", "账号"),
            ("看下何同学", "何同学", "API key"),
            ("看下何同学", "何同学", "1234 5678 9012 3"),
            ("看下何同学", "何同学", "sk-abc"),
            ("看下何同学", "何同学", "ABCD1234efgh5678"),
            ("看下何同学", "何同学", "abc\u{202e}def"),
            ("看下何同学", "何同学", ""),
            ("看下何同学", "何同学", &"长".repeat(201)),
            ("看下何同学", "何同学", &format!("@{}", "长".repeat(200))),
            (&"名".repeat(41), &"名".repeat(41), "账号"),
        ] {
            assert!(check(text, name, meaning).is_err());
        }
        for message in ["不是这个账号", &format!("这个账号{}", " ".repeat(500))] {
            assert_eq!(
                history
                    .check(["看下何同学", message].into_iter(), "何同学", "这个账号")
                    .err(),
                Some(MISSING)
            );
        }
    }

    #[test]
    fn only_an_answer_can_explain_a_name_from_a_separate_message() {
        let mut history = History::default();
        let messages = ["去 X 看土豆姐", "先去 @Poteto"];
        assert!(history
            .check(messages.into_iter(), "土豆姐", "poteto")
            .is_err());
        history.answers.insert(1);
        assert_eq!(
            history
                .check(["小号的密码", "1234"].into_iter(), "小号", "1234")
                .err(),
            Some(SECRET)
        );
        let found = history
            .check(messages.into_iter(), "土豆姐", "poteto")
            .unwrap();
        assert!(!found.offer);
        assert_eq!((found.source, found.value.as_str()), (1, "@Poteto"));
        assert!(
            history
                .check(["去 X 看土豆姐", "对"].into_iter(), "土豆姐", "poteto")
                .unwrap()
                .offer
        );
        for messages in [["先去 poteto", "土豆姐"], ["去 X 看", "poteto"]] {
            assert!(history
                .check(messages.into_iter(), "土豆姐", "poteto")
                .is_err());
        }
    }

    #[test]
    fn automatic_memory_limits_use_characters_and_the_original_message_length() {
        let name = "名".repeat(40);
        let value = "值".repeat(200);
        let message = format!("{name} 是 {value}{}", " ".repeat(257));
        assert_eq!(message.chars().count(), 500);
        assert!(check(&message, &name, &value).is_ok());
        assert!(check(&format!("{message}字"), &name, &value).is_err());
        for (n, v) in [
            ("".into(), value.clone()),
            (format!("{name}名"), value.clone()),
            (name.clone(), String::new()),
            (name.clone(), format!("{value}值")),
            (name.clone(), format!("@{value}")),
            ("a\0b".into(), "v".into()),
            ("n".into(), "a\u{202e}b".into()),
        ] {
            assert!(check(&format!("{n} 是 {v}"), &n, &v).is_err());
        }
    }

    #[test]
    fn questions_about_activity_allow_an_explanation_in_the_request() {
        for (message, name, value) in [
            ("土豆姐（@poteto）今天发推了吗？", "土豆姐", "@poteto"),
            ("看看土豆姐（poteto）是不是又发了新视频", "土豆姐", "poteto"),
            ("查下茄子哥（老番茄）是否开播", "茄子哥", "老番茄"),
            ("是否开播的土豆姐就是 poteto", "土豆姐", "poteto"),
            ("土豆姐今天是否开播？账号是 poteto", "土豆姐", "poteto"),
            (
                "账号是 poteto。看看是否有土豆姐的新视频",
                "土豆姐",
                "poteto",
            ),
        ] {
            assert_eq!(
                check(message, name, value).unwrap().value,
                value,
                "{message}"
            );
        }
    }

    #[test]
    fn punctuation_breaks_up_mixed_tokens_in_links_and_handles() {
        for value in [
            "github.com/foo-team/repo-2024",
            "xiaohongshu_user_2024",
            "ABCD1234efgh567",
        ] {
            assert_eq!(
                check(&format!("小号是 {value}"), "小号", value)
                    .unwrap()
                    .value,
                value
            );
        }
        for value in ["ABCD1234efgh5678", "example.org/ABCD1234efgh5678"] {
            assert_eq!(
                check(&format!("小号是 {value}"), "小号", value).err(),
                Some(SECRET)
            );
        }
    }

    #[test]
    fn questions_denials_and_secrets_are_refused_without_echoing_either_argument() {
        for message in [
            "土豆姐是不是 poteto",
            "poteto 是不是土豆姐？",
            "@PoTeTo 是否就是土豆姐",
            "土豆姐是否叫 poteto",
            "土豆姐的账号。是否“@poteto”？",
            "土豆姐的账号。是不是 poteto？",
            "土豆姐是 poteto 吗？",
            "土豆姐（“@poteto”） 吗？",
            "土豆姐是 poteto，对吗",
            "土豆姐（poteto），是吗",
            "土豆姐是 poteto 对不对",
            "土豆姐是 poteto，是吧？",
            "土豆姐不是 poteto，是 poteto2",
            "土豆姐并非“@poteto”",
            "土豆姐 is NOT poteto",
        ] {
            assert_eq!(
                check(message, "土豆姐", "poteto").err(),
                Some(UNCERTAIN),
                "{message}"
            );
        }
        for key in [
            "密码",
            "口令",
            "验证码",
            "校验码",
            "密钥",
            "身份证",
            "银行卡",
            "卡号",
            "CVV",
            "PassWord",
            "PASSCODE",
            "pin",
            "Otp",
            "token",
            "secret",
            "API key",
        ] {
            for (name, value) in [(key, "1234"), ("小号", key), ("小号", "1234")] {
                assert_eq!(
                    check(&format!("小号 {key} 是 1234"), name, value).err(),
                    Some(SECRET)
                );
            }
        }
        for value in [
            "1234567890123",
            "1234 5678 9123 4567 890",
            "sk-abc",
            "AZcd1234efghABcd123456789",
        ] {
            assert_eq!(
                check(&format!("小号是 {value}"), "小号", value).err(),
                Some(SECRET)
            );
        }
    }
}
