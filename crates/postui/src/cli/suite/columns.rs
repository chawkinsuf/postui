//! Which columns an ordinary run's table shows (`--columns`, task #379; live
//! view spec 2026-11-13 §5.1). A compare run has a table of its own.

use std::fmt;

/// The columns that can be left out, and whether each shows. A request's
/// name and its status always do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Columns {
    pub method: bool,
    pub time: bool,
    pub size: bool,
    pub url: bool,
}

impl Default for Columns {
    /// All but the URL.
    fn default() -> Columns {
        Columns { url: false, ..Columns::ALL }
    }
}

impl Columns {
    pub const ALL: Columns = Columns { method: true, time: true, size: true, url: true };
    const NONE: Columns = Columns { method: false, time: false, size: false, url: false };

    /// What `--columns` takes: `all`, `none`, or columns' names with commas
    /// between, in any order.
    pub fn parse(text: &str) -> Option<Columns> {
        match text {
            "all" => return Some(Columns::ALL),
            "none" => return Some(Columns::NONE),
            _ => {}
        }
        let mut columns = Columns::NONE;
        for name in text.split(',') {
            let shows = match name.trim() {
                "method" => &mut columns.method,
                "time" => &mut columns.time,
                "size" => &mut columns.size,
                "url" => &mut columns.url,
                _ => return None,
            };
            *shows = true;
        }
        Some(columns)
    }
}

impl fmt::Display for Columns {
    /// As `--columns` takes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Columns::ALL {
            return f.write_str("all");
        }
        let named =
            [("method", self.method), ("time", self.time), ("size", self.size), ("url", self.url)];
        let shown: Vec<&str> =
            named.iter().filter(|(_, shows)| *shows).map(|(name, _)| *name).collect();
        f.write_str(&if shown.is_empty() { "none".to_string() } else { shown.join(",") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every choice is written one way, which reads back as the same.
    #[test]
    fn columns_are_a_list_all_or_none() {
        #[rustfmt::skip]
        let table = [
            // what is typed, how it is written
            ("method,time,size",     Some("method,time,size")),
            ("size, time,method",    Some("method,time,size")),
            ("url",                  Some("url")),
            ("url,url",              Some("url")),
            ("all",                  Some("all")),
            ("url,size,time,method", Some("all")),
            ("none",                 Some("none")),
            ("",                     None),
            ("time,",                None),
            ("time,none",            None),
            ("URL",                  None),
            ("name",                 None),
        ];
        for (typed, written) in table {
            let columns = Columns::parse(typed);
            assert_eq!(columns.map(|c| c.to_string()).as_deref(), written, "{typed:?}");
            assert_eq!(written.and_then(Columns::parse), columns, "{typed:?}");
        }
        assert_eq!(Columns::default().to_string(), "method,time,size");
    }
}
