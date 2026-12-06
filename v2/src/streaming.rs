/// LocalAgreement-2 streaming word committer.
///
/// Compares consecutive ASR hypotheses for the same growing utterance and
/// emits only words that have stabilized (identical in two consecutive passes,
/// excluding the trailing unstable word while speech is still in progress).
/// On finalization (pause or stop), emits the remaining tail.
#[derive(Default)]
pub struct LocalAgreement {
    prev_words: Vec<String>,
    committed_count: usize,
}

impl LocalAgreement {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.prev_words.clear();
        self.committed_count = 0;
    }

    /// Process an intermediate hypothesis while the user is still speaking.
    /// Returns the newly stabilized words to type right now (if any).
    pub fn update_partial(&mut self, cleaned_text: &str) -> Option<String> {
        let words: Vec<String> = cleaned_text
            .split_whitespace()
            .map(|w| w.to_string())
            .collect();

        if words.is_empty() {
            return None;
        }

        // Common prefix between previous hypothesis and current hypothesis
        let common = self
            .prev_words
            .iter()
            .zip(words.iter())
            .take_while(|(a, b)| normalize_cmp(a) == normalize_cmp(b))
            .count();

        // Keep at least 1 trailing word uncommitted while speech is ongoing
        // so punctuation and word endings can settle.
        let safe_limit = common.min(words.len().saturating_sub(1));

        let emit = if safe_limit > self.committed_count {
            let chunk = words[self.committed_count..safe_limit].join(" ");
            self.committed_count = safe_limit;
            Some(chunk)
        } else {
            None
        };

        self.prev_words = words;
        emit
    }

    /// Finalize the current utterance (on pause or Right Ctrl stop).
    /// Returns the remaining uncommitted tail (including the last word and punctuation)
    /// and resets internal state for the next utterance.
    pub fn finalize(&mut self, cleaned_text: &str) -> Option<String> {
        let words: Vec<String> = cleaned_text
            .split_whitespace()
            .map(|w| w.to_string())
            .collect();

        let emit = if words.len() > self.committed_count {
            Some(words[self.committed_count..].join(" "))
        } else {
            None
        };

        self.reset();
        emit
    }
}

/// Compare words case-insensitively and ignoring trailing punctuation so that
/// e.g. "привет" -> "привет," still counts as agreed.
fn normalize_cmp(w: &str) -> String {
    w.trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | '…' | ':' | ';'))
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_only_agreed_prefix_and_final_tail() {
        let mut la = LocalAgreement::new();
        // Pass 1: nothing agreed yet
        assert_eq!(la.update_partial("Привет как"), None);
        // Pass 2: "Привет" and "как" agreed, keep last word ("дела") uncommitted
        assert_eq!(
            la.update_partial("Привет, как дела"),
            Some("Привет, как".to_string())
        );
        // Pass 3: "дела" agreed, keep "у" uncommitted
        assert_eq!(
            la.update_partial("Привет, как дела у"),
            Some("дела".to_string())
        );
        // Finalize: emit remaining tail
        assert_eq!(
            la.finalize("Привет, как дела у тебя?"),
            Some("у тебя?".to_string())
        );
    }

    #[test]
    fn short_single_pass_emits_on_finalize() {
        let mut la = LocalAgreement::new();
        assert_eq!(la.update_partial("Хорошо"), None);
        assert_eq!(la.finalize("Хорошо."), Some("Хорошо.".to_string()));
    }
}
