use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

static EN_SHORT: OnceLock<HashSet<&'static str>> = OnceLock::new();
static RE_LATIN: OnceLock<Regex> = OnceLock::new();
static RE_NOISE_Y: OnceLock<Regex> = OnceLock::new();
static RE_HESITATION: OnceLock<Regex> = OnceLock::new();
static RE_CAP_MARKER: OnceLock<Regex> = OnceLock::new();
static RE_SPACE_PUNCT: OnceLock<Regex> = OnceLock::new();
static RE_MULTI_SPACE: OnceLock<Regex> = OnceLock::new();
static RE_GHOST_SENTENCE: OnceLock<Regex> = OnceLock::new();

fn en_short() -> &'static HashSet<&'static str> {
    EN_SHORT.get_or_init(|| {
        [
            "ok", "hi", "no", "yes", "wow", "the", "and", "or", "but", "in", "on", "at", "to",
            "for", "lol", "omg", "bye",
        ]
        .into_iter()
        .collect()
    })
}

static IT_REPLACEMENTS: &[(&str, &str)] = &[
    ("пул реквест", "pull request"),
    ("пулл реквест", "pull request"),
    ("мердж реквест", "merge request"),
    ("чат джипити", "ChatGPT"),
    ("виэс код", "VS Code"),
    ("вс код", "VS Code"),
    ("си ай си ди", "CI/CD"),
    ("гитхаб", "GitHub"),
    ("гитлаб", "GitLab"),
    ("докер", "Docker"),
    ("кубернетес", "Kubernetes"),
    ("тайпскрипт", "TypeScript"),
    ("джаваскрипт", "JavaScript"),
    ("постгрес", "Postgres"),
    ("редис", "Redis"),
    ("чатгпт", "ChatGPT"),
    ("джипити", "GPT"),
    ("джемини", "Gemini"),
    ("джейсон", "JSON"),
    ("ямл", "YAML"),
    ("вебхук", "webhook"),
    ("эндпоинт", "endpoint"),
    ("фронтенд", "frontend"),
    ("бэкенд", "backend"),
    ("деплой", "deploy"),
    ("коммит", "commit"),
];

static RE_IT: OnceLock<Regex> = OnceLock::new();
static RE_WORD: OnceLock<Regex> = OnceLock::new();

fn it_regex() -> &'static Regex {
    RE_IT.get_or_init(|| {
        let mut alternatives: Vec<String> = IT_REPLACEMENTS
            .iter()
            .map(|(spoken, _)| {
                spoken
                    .split_whitespace()
                    .map(|word| {
                        word.chars()
                            .map(|c| if c == 'е' { "[её]".to_string() } else { regex::escape(&c.to_string()) })
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join(r"\s+")
            })
            .collect();
        // Longer phrases first so multi-word terms win over their single-word tails.
        alternatives.sort_by_key(|p| std::cmp::Reverse(p.chars().count()));
        Regex::new(&format!(r"(?i)\b(?:{})\b", alternatives.join("|"))).unwrap()
    })
}

fn normalize_it_match(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .replace('ё', "е")
}

fn apply_it_replacements(input: &str) -> String {
    it_regex()
        .replace_all(input, |caps: &regex::Captures| {
            let key = normalize_it_match(&caps[0]);
            IT_REPLACEMENTS
                .iter()
                .find(|(spoken, _)| *spoken == key)
                .map(|(_, replacement)| (*replacement).to_string())
                .unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned()
}

fn remove_duplicate_words(input: &str) -> String {
    let re_word = RE_WORD.get_or_init(|| Regex::new(r"\p{L}+").unwrap());
    let mut out = String::with_capacity(input.len());
    let mut last_end = 0;
    let mut last_word: Option<String> = None;
    for m in re_word.find_iter(input) {
        let gap = &input[last_end..m.start()];
        let word = m.as_str();
        let lower = word.to_lowercase();
        let is_dup = last_word.as_deref() == Some(lower.as_str())
            && gap.chars().all(|c| c.is_whitespace());
        if is_dup {
            last_end = m.end();
            continue;
        }
        out.push_str(gap);
        out.push_str(word);
        last_word = Some(lower);
        last_end = m.end();
    }
    out.push_str(&input[last_end..]);
    out
}

/// 1-to-1 port of `desktop.dictation.clean_dictation_text`:
/// - Drops garbage Latin tokens (keeps `_EN_SHORT` or words len >= 3 with >= 2 vowels)
/// - Drops ghost leading `ы`/`Ы` before a Russian letter
/// - Drops hesitation fillers ("э-э-э", "эм", "мм", "а-а") preserving trailing punctuation
///   and capitalizing the following word if the filler started a sentence
/// - Collapses spaces before punctuation and duplicate spaces
#[cfg(test)]
pub fn clean_dictation_text(input: &str) -> String {
    clean_dictation_text_with_options(input, false, false, true)
}

pub fn is_ghost_hallucination(text: &str) -> bool {
    let normalized = text
        .trim()
        .trim_end_matches(['.', '!', '?', ',', '…'])
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "oh" | "ohh" | "uh" | "um" | "ah" | "hmm" | "mm" | "эф" | "эм" | "хм" | "мм" | "ээ"
            | "а" | "э" | "м" | "ох" | "эх" | "okay" | "ok"
    )
}

pub fn is_soft_ghost_word(text: &str) -> bool {
    let normalized = text
        .trim()
        .trim_end_matches(['.', '!', '?', ',', '…'])
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "да" | "окей" | "ага" | "угу" | "ой" | "ай"
    )
}

pub fn clean_dictation_text_with_options(
    input: &str,
    preserve_latin: bool,
    apply_it_replacements: bool,
    remove_fillers: bool,
) -> String {
    let re_latin = RE_LATIN.get_or_init(|| Regex::new(r"[a-zA-Z]+").unwrap());
    let re_noise_y = RE_NOISE_Y
        .get_or_init(|| Regex::new(r"(^| )[ыЫ]([а-яёА-ЯЁ])").unwrap());
    // Rust regex has no lookarounds, so we match optional leading boundary char explicitly
    let re_hesitation = RE_HESITATION.get_or_init(|| {
        Regex::new(r"(?i)(^|[^\p{L}\p{N}_])((?:э+(?:-+э*)*м*|м{2,}|м(?:-+м+)+|а(?:-+а*)+)[.,!?…-]*)(?:$|([^\p{L}\p{N}_]))")
            .unwrap()
    });
    let re_cap_marker = RE_CAP_MARKER.get_or_init(|| Regex::new(r"\x00\s*(\p{L}?)").unwrap());
    let re_space_punct = RE_SPACE_PUNCT.get_or_init(|| Regex::new(r"\s+([.,!?…])").unwrap());
    let re_multi_space = RE_MULTI_SPACE.get_or_init(|| Regex::new(r" {2,}").unwrap());

    // 1. Filter Latin tokens (skip when preserving Latin, e.g. GigaAM v4)
    let s1 = if preserve_latin {
        input.to_string()
    } else {
        let short = en_short();
        re_latin
            .replace_all(input, |caps: &regex::Captures| {
                let w = &caps[0];
                if short.contains(w.to_lowercase().as_str()) {
                    return w.to_string();
                }
                let vowels = w
                    .bytes()
                    .filter(|b| matches!(b.to_ascii_lowercase(), b'a' | b'e' | b'i' | b'o' | b'u'))
                    .count();
                if vowels >= 2 && w.len() >= 3 {
                    w.to_string()
                } else {
                    String::new()
                }
            })
            .into_owned()
    };
    let s1 = s1.trim();

    // 2. Drop ghost leading "ы" before Russian letter
    let s2 = re_noise_y.replace_all(s1, "$1$2");
    let s2 = s2.trim();

    // 3. Drop hesitation fillers (loop in case two fillers are adjacent)
    let mut s3 = s2.to_string();
    if remove_fillers {
        loop {
            let mut changed = false;
            let next = re_hesitation
                .replace(&s3, |caps: &regex::Captures| {
                    changed = true;
                    let lead = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    let filler = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                    let trail = caps.get(3).map(|m| m.as_str()).unwrap_or("");
                    let full_end = caps.get(0).unwrap().end();
                    let rest = &s3[full_end..];
                    if rest.trim().is_empty() && trail.trim().is_empty() {
                        let punct: String = filler
                            .chars()
                            .filter(|c| matches!(c, '.' | '!' | '?' | '…'))
                            .collect();
                        format!("{lead}{punct}{trail}")
                    } else {
                        let starts_upper = filler
                            .chars()
                            .next()
                            .map(|c| c.is_uppercase())
                            .unwrap_or(false);
                        if starts_upper {
                            format!("{lead}\x00{trail}")
                        } else {
                            format!("{lead}{trail}")
                        }
                    }
                })
                .into_owned();
            s3 = next;
            if !changed {
                break;
            }
        }
    }

    // 3b. Strip pause-hallucinated standalone backchannels after punctuation.
    // Matches e.g. "Пуш сразу. Да." -> "Пуш сразу."
    // and "с косяками? Да. И я..." -> "с косяками? И я..."
    let s3 = if remove_fillers {
        let re_ghost = RE_GHOST_SENTENCE.get_or_init(|| {
            Regex::new(r"(?i)([.!?…])\s+(?:да|окей|ок|эф|эм|хм|мм|эх|ох|а|э|okay|ok|ohh?|hmm?)[.…](?:$|(\s+))").unwrap()
        });
        let mut cur = s3;
        loop {
            let next = re_ghost.replace_all(&cur, "$1$2").into_owned();
            if next == cur {
                break;
            }
            cur = next;
        }
        cur
    } else {
        s3
    };

    // 4. Capitalize word after sentence-initial filler
    let s4 = re_cap_marker.replace_all(&s3, |caps: &regex::Captures| {
        caps.get(1)
            .map(|m| m.as_str().to_uppercase())
            .unwrap_or_default()
    });
    let s4 = s4.into_owned();

    // Remove consecutive duplicate words when requested
    let s4 = if remove_fillers {
        remove_duplicate_words(&s4)
    } else {
        s4
    };

    // IT term replacements
    let s4 = if apply_it_replacements {
        self::apply_it_replacements(&s4)
    } else {
        s4
    };

    // 5. Collapse spaces before punctuation and duplicate spaces
    let s5 = re_space_punct.replace_all(&s4, "$1");
    let s6 = re_multi_space.replace_all(&s5, " ");
    s6.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_ghost_okay_hallucination() {
        assert!(is_ghost_hallucination("Okay."));
        assert!(is_ghost_hallucination("ok!"));
        assert!(is_ghost_hallucination("  OK  "));
        assert!(is_ghost_hallucination("Ohh."));
        assert!(is_ghost_hallucination("oh"));
        assert!(is_ghost_hallucination("Hmm."));
        assert!(is_ghost_hallucination("uh!"));
        assert!(!is_ghost_hallucination("Okay, let's go."));
        assert!(!is_ghost_hallucination("Привет"));
    }

    #[test]
    fn detects_russian_ghost_fillers() {
        assert!(is_ghost_hallucination("Эф."));
        assert!(is_ghost_hallucination("эм"));
    }

    #[test]
    fn detects_soft_ghost_words() {
        assert!(is_soft_ghost_word("Да."));
        assert!(is_soft_ghost_word("Окей."));
        assert!(!is_soft_ghost_word("Okay."));
        assert!(!is_soft_ghost_word("ok!"));
        assert!(!is_soft_ghost_word("  OK  "));
        assert!(!is_soft_ghost_word("Да, я согласен."));
        assert!(!is_soft_ghost_word("Привет."));
    }

    #[test]
    fn strips_ghost_words_after_punctuation() {
        assert_eq!(clean_dictation_text("На самом деле. Да."), "На самом деле.");
        assert_eq!(
            clean_dictation_text("закончил речь. Эф. А на самом деле"),
            "закончил речь. А на самом деле"
        );
        assert_eq!(clean_dictation_text("все звуки. Да. Да."), "все звуки.");
    }

    #[test]
    fn drops_garbage_latin_keeps_valid() {
        assert_eq!(clean_dictation_text("Привет xk мир"), "Привет мир");
        assert_eq!(clean_dictation_text("Привет ok Google"), "Привет ok Google");
    }

    #[test]
    fn drops_ghost_y() {
        assert_eq!(clean_dictation_text("ыПривет ымир"), "Привет мир");
    }

    #[test]
    fn drops_hesitations_and_capitalizes() {
        assert_eq!(clean_dictation_text("Э-э-э, привет мир."), "Привет мир.");
        assert_eq!(clean_dictation_text("Привет, ммм, как дела?"), "Привет, как дела?");
        assert_eq!(clean_dictation_text("А это хорошо"), "А это хорошо");
        assert_eq!(clean_dictation_text("Привет э-э."), "Привет.");
    }

    #[test]
    fn preserve_latin_keeps_english_terms() {
        assert_eq!(
            clean_dictation_text_with_options("Git API SQL v4", true, false, true),
            "Git API SQL v4"
        );
    }

    #[test]
    fn applies_it_replacements() {
        assert_eq!(
            clean_dictation_text_with_options("гитхаб пул реквест", false, true, true),
            "GitHub pull request"
        );
    }

    #[test]
    fn strips_pause_hallucinated_da_and_okay() {
        assert_eq!(clean_dictation_text("Пуш сразу. Да."), "Пуш сразу.");
        assert_eq!(
            clean_dictation_text("Потому что за подарок с косяками? Да. И я не щёлкаю."),
            "Потому что за подарок с косяками? И я не щёлкаю."
        );
        assert_eq!(clean_dictation_text("Да."), "Да.");
        assert_eq!(clean_dictation_text("Да, я согласен."), "Да, я согласен.");
        assert_eq!(clean_dictation_text("Скажи да и пошли."), "Скажи да и пошли.");
    }

    #[test]
    fn removes_consecutive_duplicates_when_enabled() {
        assert_eq!(
            clean_dictation_text_with_options("я я пошёл", false, false, true),
            "я пошёл"
        );
        assert_eq!(
            clean_dictation_text_with_options("я я пошёл", false, false, false),
            "я я пошёл"
        );
    }
}
