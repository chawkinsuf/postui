//! A run's failures, or with `--inspect` all of its requests, as they stand
//! while they are looked at, copied and sent again (triage spec 2026-12-30
//! §5). No terminal in it.

use crate::cli::suite::Item;

/// The requests there are to look at, in sidebar order, each with its latest
/// result.
pub(super) struct Failures {
    items: Vec<Item>,
    /// Whether they are all of the run's, those that passed too (triage spec
    /// I4): only an item's result says whether it failed.
    pub all: bool,
    /// What the last key came to, shown until the next one.
    pub note: Option<String>,
}

impl Failures {
    pub(super) fn new(items: Vec<Item>) -> Failures {
        Failures { items, all: false, note: None }
    }

    pub(super) fn items(&self) -> &[Item] {
        &self.items
    }

    /// Request `slug`'s, if it is one of them.
    pub(super) fn of(&self, slug: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.result.request == slug)
    }

    pub(super) fn still_failing(&self) -> Vec<&Item> {
        self.items.iter().filter(|item| !item.result.passed()).collect()
    }

    /// The item to look at first: the first that fails, else the first.
    pub(super) fn first(&self) -> usize {
        self.items.iter().position(|item| !item.result.passed()).unwrap_or(0)
    }

    /// Each request sent again takes its new result; one not in `sent` keeps
    /// its own.
    pub(super) fn update(&mut self, sent: Vec<Item>) {
        for new in sent {
            let same = |item: &&mut Item| item.result.request == new.result.request;
            if let Some(item) = self.items.iter_mut().find(same) {
                *item = new;
            }
        }
    }

    /// Leaves only what still fails, unless [`Self::all`] are to stay.
    pub(super) fn drop_passed(&mut self) {
        let all = self.all;
        self.items.retain(|item| all || !item.result.passed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::suite::SuiteResult;

    fn failed(slug: &str, status: u16) -> Item {
        let result = SuiteResult { status: Some(status), ..SuiteResult::blank(slug.into()) };
        Item { name: slug.to_uppercase(), result, exchange: None }
    }

    fn statuses(items: &[&Item]) -> Vec<(String, u16)> {
        items.iter().map(|f| (f.result.request.clone(), f.result.status.unwrap())).collect()
    }

    /// Triage spec K4: a request that passed is no failure any more, one
    /// that failed again has its new result, and one that wasn't sent, as
    /// when Ctrl+C stopped the resend, keeps its earlier one.
    #[test]
    fn a_resend_updates_only_what_it_sent() {
        let slugs = ["main/a", "main/b", "main/c"];
        let mut failures = Failures::new(slugs.map(|slug| failed(slug, 500)).into());
        failures.update(vec![failed("main/b", 404), failed("main/a", 200)]);
        let still = [("main/b".to_string(), 404), ("main/c".to_string(), 500)];
        assert_eq!(statuses(&failures.still_failing()), still);
        // The one that passed stays in the list until it is dropped.
        assert_eq!(failures.items().len(), 3);
        assert_eq!(failures.items()[0].result.status, Some(200));
        assert_eq!(failures.first(), 1);
        failures.drop_passed();
        assert_eq!(statuses(&failures.items().iter().collect::<Vec<_>>()), still);
    }

    /// Triage spec I4: with all of the run's there, the first to look at is
    /// the first failure, and none is dropped for passing.
    #[test]
    fn all_of_a_runs_requests_stay() {
        let mut failures = Failures::new(vec![failed("main/a", 200), failed("main/b", 500)]);
        failures.all = true;
        assert_eq!(failures.first(), 1);
        failures.update(vec![failed("main/b", 200)]);
        failures.drop_passed();
        assert_eq!((failures.items().len(), failures.first()), (2, 0));
    }
}
