//! `--details`: what goes under a compare run's rows (compare details spec
//! 2026-12-24, task #370). Only the text has it: the JSON is the same with
//! every value.

/// What a compare run prints under its rows (D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Details {
    /// The rows alone.
    None,
    /// Why a side failed, the first header that differs and the first place
    /// in the body: the default (D2).
    #[default]
    Summary,
}

impl Details {
    /// Each value, in the order `-i` steps through them (D14).
    pub const ALL: [Details; 2] = [Details::None, Details::Summary];

    /// The word `--details` takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Details::None => "none",
            Details::Summary => "summary",
        }
    }

    pub fn parse(word: &str) -> Option<Details> {
        Details::ALL.into_iter().find(|details| details.as_str() == word)
    }
}
