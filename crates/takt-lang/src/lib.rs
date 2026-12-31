pub mod buffer;
pub mod classifier;
pub mod dict;
pub mod keymap;
pub mod ngram;

pub use buffer::{CommittedWord, LastAutoSwitch, TypedWordBuffer};
pub use classifier::{
    classify_word, convert_preceding_ru_short_word, detect_capslock_inversion, match_hotstring,
    AutoDecision,
};
pub use dict::{is_en_word, is_ru_word};
pub use keymap::{convert_string, Converted};
pub use ngram::{score_en_word, score_ru_word};
