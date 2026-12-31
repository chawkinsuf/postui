//! A run's failures as they stand while they are looked at, copied and sent
//! again (triage spec 2026-12-30 §5). No terminal in it.

use crate::cli::suite::Failed;

/// The requests that failed in the run, in sidebar order, each with its
/// latest result.
pub(super) struct Failures {
    items: Vec<Failed>,
    /// What the last key came to, shown until the next one.
    pub note: Option<String>,
}

impl Failures {
    pub(super) fn new(items: Vec<Failed>) -> Failures {
        Failures { items, note: None }
    }

    pub(super) fn items(&self) -> &[Failed] {
        &self.items
    }

    /// Request `slug`'s, if it is one of them.
    pub(super) fn of(&self, slug: &str) -> Option<&Failed> {
        self.items.iter().find(|item| item.result.request == slug)
    }

    pub(super) fn still_failing(&self) -> Vec<&Failed> {
        self.items.iter().filter(|item| !item.result.passed()).collect()
    }

    /// Each request sent again takes its new result; one not in `sent` keeps
    /// its own.
    pub(super) fn update(&mut self, sent: Vec<Failed>) {
        for new in sent {
            let same = |item: &&mut Failed| item.result.request == new.result.request;
            if let Some(item) = self.items.iter_mut().find(same) {
                *item = new;
            }
        }
    }

    pub(super) fn drop_passed(&mut self) {
        self.items.retain(|item| !item.result.passed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::suite::SuiteResult;

    fn failed(slug: &str, status: u16) -> Failed {
        let result = SuiteResult { status: Some(status), ..SuiteResult::blank(slug.into()) };
        Failed { name: slug.to_uppercase(), result, exchange: None }
    }

    fn statuses(items: &[&Failed]) -> Vec<(String, u16)> {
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
        failures.drop_passed();
        assert_eq!(statuses(&failures.items().iter().collect::<Vec<_>>()), still);
    }
}
