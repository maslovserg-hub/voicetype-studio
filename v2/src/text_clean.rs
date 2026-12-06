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

/// 1-to-1 port of `desktop.dictation.clean_dictation_text`:
/// - Drops garbage Latin tokens (keeps `_EN_SHORT` or words len >= 3 with >= 2 vowels)
/// - Drops ghost leading `ы`/`Ы` before a Russian letter
/// - Drops hesitation fillers ("э-э-э", "эм", "мм", "а-а") preserving trailing punctuation
///   and capitalizing the following word if the filler started a sentence
/// - Collapses spaces before punctuation and duplicate spaces
pub fn clean_dictation_text(input: &str) -> String {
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

    // 1. Filter Latin tokens
    let short = en_short();
    let s1 = re_latin.replace_all(input, |caps: &regex::Captures| {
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
    });
    let s1 = s1.trim();

    // 2. Drop ghost leading "ы" before Russian letter
    let s2 = re_noise_y.replace_all(s1, "$1$2");
    let s2 = s2.trim();

    // 3. Drop hesitation fillers (loop in case two fillers are adjacent)
    let mut s3 = s2.to_string();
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

    // 4. Capitalize word after sentence-initial filler
    let s4 = re_cap_marker.replace_all(&s3, |caps: &regex::Captures| {
        caps.get(1)
            .map(|m| m.as_str().to_uppercase())
            .unwrap_or_default()
    });

    // 5. Collapse spaces before punctuation and duplicate spaces
    let s5 = re_space_punct.replace_all(&s4, "$1");
    let s6 = re_multi_space.replace_all(&s5, " ");
    s6.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
