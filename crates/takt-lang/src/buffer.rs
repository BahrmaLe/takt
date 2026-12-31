#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastAutoSwitch {
    pub raw: String,
    pub converted: String,
    pub target_is_ru: bool,
    pub trailing: Option<char>,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedWord {
    pub word: String,
    pub trailing: Option<char>,
}

#[derive(Clone, Debug, Default)]
pub struct TypedWordBuffer {
    chars: Vec<char>,
    last_committed: Option<CommittedWord>,
    last_switch: Option<LastAutoSwitch>,
    prev_space_word: Option<String>,
}

const MAX_WORD_CHARS: usize = 64;

impl TypedWordBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_char(&mut self, ch: char) {
        self.last_committed = None;
        self.last_switch = None;
        if self.chars.len() >= MAX_WORD_CHARS {
            self.chars.clear();
        }
        self.chars.push(ch);
    }

    pub fn pop_char(&mut self) {
        if self.chars.pop().is_none() {
            self.prev_space_word = None;
        }
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.last_committed = None;
        self.prev_space_word = None;
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn peek_word(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn take_word(&mut self) -> String {
        let s: String = self.chars.iter().collect();
        self.chars.clear();
        s
    }

    pub fn commit_word(&mut self, trailing: Option<char>) -> String {
        let word: String = self.chars.iter().collect();
        self.chars.clear();
        if !word.is_empty() {
            self.last_committed = Some(CommittedWord {
                word: word.clone(),
                trailing,
            });
        }
        word
    }

    pub fn commit_word_with_prev(&mut self, trailing: Option<char>) -> (String, Option<String>) {
        let prev = self.prev_space_word.take();
        let word = self.commit_word(trailing);
        if trailing == Some(' ') && !word.is_empty() {
            self.prev_space_word = Some(word.clone());
        }
        (word, prev)
    }

    pub fn take_last_committed(&mut self) -> Option<CommittedWord> {
        self.last_committed.take()
    }

    pub fn set_last_committed(&mut self, word: String, trailing: Option<char>) {
        if !word.is_empty() {
            self.last_committed = Some(CommittedWord { word, trailing });
        }
    }

    pub fn record_auto_switch(
        &mut self,
        raw: String,
        converted: String,
        target_is_ru: bool,
        trailing: Option<char>,
        at_ms: u64,
    ) {
        self.last_committed = None;
        self.prev_space_word = None;
        self.last_switch = Some(LastAutoSwitch {
            raw,
            converted,
            target_is_ru,
            trailing,
            at_ms,
        });
    }

    pub fn take_recent_undo(&mut self, now_ms: u64, window_ms: u64) -> Option<LastAutoSwitch> {
        let recent = self
            .last_switch
            .as_ref()
            .is_some_and(|s| now_ms.saturating_sub(s.at_ms) <= window_ms);
        if recent {
            self.last_switch.take()
        } else {
            None
        }
    }

    pub fn clear_undo(&mut self) {
        self.last_switch = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_tracks_word_and_one_tap_undo() {
        let mut buf = TypedWordBuffer::new();
        for c in "ghbdtn".chars() {
            buf.push_char(c);
        }
        assert_eq!(buf.take_word(), "ghbdtn");
        assert!(buf.is_empty());

        buf.record_auto_switch("ghbdtn".into(), "привет".into(), true, Some(' '), 1000);
        assert!(buf.take_recent_undo(9000, 4000).is_none());
        let undo = buf.take_recent_undo(2500, 4000).unwrap();
        assert_eq!(undo.raw, "ghbdtn");
        assert_eq!(undo.converted, "привет");
        assert_eq!(undo.trailing, Some(' '));
        assert!(buf.take_recent_undo(2600, 4000).is_none());
    }

    #[test]
    fn commit_word_preserves_word_for_double_lshift_after_space() {
        let mut buf = TypedWordBuffer::new();
        for c in "rfr".chars() {
            buf.push_char(c);
        }
        let w = buf.commit_word(Some(' '));
        assert_eq!(w, "rfr");
        assert!(buf.is_empty());
        let committed = buf.take_last_committed().unwrap();
        assert_eq!(committed.word, "rfr");
        assert_eq!(committed.trailing, Some(' '));
        assert!(buf.take_last_committed().is_none());
    }

    #[test]
    fn multi_word_autoswitch_preserves_spaces_when_delimiter_swallowed() {
        // Simulates hooks.rs returning LRESULT(1) on Space and tray.rs sending bs = raw.chars().count()
        let mut editor: Vec<char> = Vec::new();
        let mut buf = TypedWordBuffer::new();

        for (raw, conv) in [("ghbdtn", "привет"), ("rfr", "как"), ("ltkf", "дела")] {
            for c in raw.chars() {
                editor.push(c);
                buf.push_char(c);
            }
            let word = buf.commit_word(Some(' '));
            // Delimiter was swallowed, so editor ends with `raw` (NO space yet)
            let bs = word.chars().count();
            for _ in 0..bs {
                editor.pop();
            }
            editor.extend(conv.chars());
            editor.push(' ');
            buf.record_auto_switch(word, conv.to_string(), true, Some(' '), 100);
        }
        let final_text: String = editor.into_iter().collect();
        assert_eq!(final_text, "привет как дела ");
    }

    #[test]
    fn double_lshift_retoggle_keeps_last_committed() {
        let mut buf = TypedWordBuffer::new();
        buf.push_char('л');
        buf.push_char('и');
        assert_eq!(buf.commit_word(Some(' ')), "ли");

        // First double-LShift converts ли -> kb and stores kb back
        let c1 = buf.take_last_committed().unwrap();
        assert_eq!(c1.word, "ли");
        buf.set_last_committed("kb".into(), c1.trailing);

        // Second double-LShift toggles kb -> ли cleanly from buffer (no clipboard fallback!)
        let c2 = buf.take_last_committed().unwrap();
        assert_eq!(c2.word, "kb");
        assert_eq!(c2.trailing, Some(' '));
        buf.set_last_committed("ли".into(), c2.trailing);
        assert_eq!(buf.take_last_committed().unwrap().word, "ли");
    }

    #[test]
    fn retroactive_lookback_tracks_previous_space_word_and_clears_on_backspace_or_clear() {
        let mut buf = TypedWordBuffer::new();
        buf.push_char('z');
        let (w1, p1) = buf.commit_word_with_prev(Some(' '));
        assert_eq!(w1, "z");
        assert_eq!(p1, None);

        for c in "ljvf".chars() {
            buf.push_char(c);
        }
        let (w2, p2) = buf.commit_word_with_prev(Some(' '));
        assert_eq!(w2, "ljvf");
        assert_eq!(p2.as_deref(), Some("z"));

        // Backspace on empty word clears prev_space_word (crossed the space)
        buf.pop_char();
        buf.push_char('x');
        let (_, p3) = buf.commit_word_with_prev(Some(' '));
        assert_eq!(p3, None);

        // clear() wipes prev_space_word
        buf.clear();
        buf.push_char('y');
        let (_, p4) = buf.commit_word_with_prev(Some(' '));
        assert_eq!(p4, None);
    }
}
