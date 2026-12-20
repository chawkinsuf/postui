//! A compare run's comparison of two responses to one request (#346 spec,
//! §8 and §10): what differs between side A's response and side B's.

/// One of a compare run's two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    A,
    B,
}

/// The most differences kept for one request; the rest are only counted
/// ([`Found`]), so two huge bodies that differ everywhere cost no more
/// than this many lines of text.
pub const MAX_DIFFERENCES: usize = 100;

/// One thing that differs between the two responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Difference {
    Status {
        a: u16,
        b: u16,
    },
    /// `name` lower-case; a header sent more than once is its values
    /// joined with `, `. `None` on the side that lacks it.
    Header {
        name: String,
        a: Option<String>,
        b: Option<String>,
    },
    /// `exact`: two values that differ at `at`, as compact JSON text.
    Value {
        at: String,
        a: String,
        b: String,
    },
    /// A key that one side has and the other doesn't; `shape` says which
    /// comparison found it.
    OnlyOn {
        at: String,
        side: Side,
        shape: bool,
    },
    /// `exact`: an array's length, or with `at` empty a stream's count of
    /// values.
    Length {
        at: String,
        a: usize,
        b: usize,
    },
    /// `shape`: the kinds seen at `at` on each side (`string`,
    /// `number or string`).
    Kinds {
        at: String,
        a: String,
        b: String,
    },
    /// Two bodies that aren't JSON differ from this line on (1-based).
    Text {
        line: usize,
    },
    /// Two bodies that aren't JSON differ, in these sizes.
    Bytes {
        a: usize,
        b: usize,
    },
    /// The body reads as JSON on `json` and not on the other side.
    JsonOnOne {
        json: Side,
    },
    /// A skip entry that couldn't be applied.
    Skip {
        entry: String,
        message: String,
    },
}

/// Differences as they are found: the first [`MAX_DIFFERENCES`] kept, the
/// rest counted.
#[derive(Default)]
pub struct Found {
    pub kept: Vec<Difference>,
    pub more: usize,
}

impl Found {
    pub fn push(&mut self, d: Difference) {
        if self.full() {
            self.more += 1;
        } else {
            self.kept.push(d);
        }
    }

    /// Whether no more differences are kept: a caller with a costly one to
    /// build counts it instead (`more += 1`).
    pub fn full(&self) -> bool {
        self.kept.len() >= MAX_DIFFERENCES
    }
}
