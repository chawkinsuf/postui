//! `--details`: what goes under a compare run's rows (compare details spec
//! 2026-12-24, task #370). Only the text has it: the JSON is the same with
//! every value.

use postui_core::compare::Detail;

/// How many differences of a request `--details list` prints unless
/// `--details-limit` says (D5).
pub const DETAILS_LIMIT: usize = 100;

/// What a compare run prints under its rows (D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Details {
    /// The rows alone.
    None,
    /// Why a side failed, the first header that differs and the first place
    /// in the body: the default (D2).
    #[default]
    Summary,
    /// Why a side failed, and every place that differs with both values
    /// (D3).
    List,
}

impl Details {
    /// Each value, in the order `-i` steps through them (D14).
    pub const ALL: [Details; 3] = [Details::None, Details::Summary, Details::List];

    /// The word `--details` takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Details::None => "none",
            Details::Summary => "summary",
            Details::List => "list",
        }
    }

    pub fn parse(word: &str) -> Option<Details> {
        Details::ALL.into_iter().find(|details| details.as_str() == word)
    }

    /// Whether `--details-limit` means anything to it (D6a).
    pub fn limited(self) -> bool {
        matches!(self, Details::List)
    }

    /// What the comparison is to write for it, `limit` as `--details-limit`
    /// gives it.
    pub(super) fn detail(self, limit: usize) -> Detail {
        match self {
            Details::None | Details::Summary => Detail::Summary,
            Details::List => Detail::List { limit },
        }
    }
}
