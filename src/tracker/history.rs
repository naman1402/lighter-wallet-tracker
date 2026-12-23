use std::collections::BTreeMap;

/// Newest fills, and newest funding payments, kept per account.
const MAX_ENTRIES: usize = 500;

/// Whether entries may be missing between the oldest and newest ones held.
/// Never a claim about activity before the oldest entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// REST has not caught up with the stream yet.
    Syncing,
    /// No known hole.
    Continuous,
    /// REST ended without reaching the last entry known before an interruption,
    /// so entries may be missing. Reconciliation keeps retrying.
    Gap,
}

/// Bounded history keyed by upstream ID, merged from the stream and REST.
#[derive(Debug, Clone)]
pub struct History<T> {
    pub entries: BTreeMap<i64, T>,
    pub coverage: Coverage,
    /// Stream coverage broke, so a backfill has to reach `last_known` again.
    interrupted: bool,
    last_known: Option<i64>,
    /// Newest snapshot ID. A quiet market can have a much older last fill.
    stream_from: Option<i64>,
    /// The only backfill allowed to settle `coverage`; 0 when there is none.
    run: u64,
    oldest_fetched: Option<i64>,
}

impl<T> History<T> {
    pub(super) fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            coverage: Coverage::Syncing,
            interrupted: false,
            last_known: None,
            stream_from: None,
            run: 0,
            oldest_fetched: None,
        }
    }

    pub(super) fn run(&self) -> u64 {
        self.run
    }

    pub(super) fn oldest(&self) -> Option<i64> {
        self.entries.first_key_value().map(|(id, _)| *id)
    }

    /// Returns whether the entry is new and recent enough to keep.
    pub(super) fn insert(&mut self, id: i64, entry: T) -> bool {
        if self.entries.contains_key(&id) {
            return false;
        }
        self.entries.insert(id, entry);
        if self.entries.len() > MAX_ENTRIES {
            self.entries.pop_first();
        }
        self.entries.contains_key(&id)
    }

    /// The stream restarted with a snapshot up to `newest`.
    pub(super) fn resume(&mut self, newest: Option<i64>) {
        self.stream_from = newest;
    }

    /// The stream broke. An unresolved gap keeps its older starting point.
    pub(super) fn interrupt(&mut self) {
        if !self.interrupted {
            self.interrupted = true;
            self.last_known = self.entries.last_key_value().map(|(id, _)| *id);
        }
        if self.coverage == Coverage::Continuous {
            self.coverage = Coverage::Syncing;
        }
        self.run = 0;
    }

    /// Starts paging from the newest REST entry, superseding any earlier backfill.
    pub(super) fn begin(&mut self, run: u64) {
        self.run = run;
        self.oldest_fetched = None;
    }

    /// Merges a REST page, newest first, and returns the cursor if older pages are needed.
    pub(super) fn merge_page(
        &mut self,
        run: u64,
        page: Vec<(i64, T)>,
        next: Option<String>,
    ) -> Option<String> {
        let newest = page.iter().map(|(id, _)| *id).max();
        let oldest = page.iter().map(|(id, _)| *id).min();
        let reached = match self.last_known {
            Some(known) => page.iter().any(|(id, _)| *id == known),
            None => next.is_none(),
        };
        for (id, entry) in page {
            // Only REST carries realized PnL, so its copy replaces a streamed one.
            match self.entries.get_mut(&id) {
                Some(held) => *held = entry,
                None => _ = self.insert(id, entry),
            }
        }
        if run != self.run || self.coverage == Coverage::Continuous {
            return None;
        }
        let (Some(newest), Some(oldest)) = (newest, oldest) else {
            // An empty page proves nothing about an interruption.
            self.settle(!self.interrupted && self.stream_from.is_none());
            return None;
        };
        let joined = match self.oldest_fetched {
            // REST can trail the stream, leaving a hole above its newest entry.
            None => self.stream_from.is_none_or(|from| newest >= from),
            // A cursor that stops descending would loop forever.
            Some(previous) => oldest < previous,
        };
        if !joined && !self.interrupted {
            self.interrupted = true;
            self.last_known = Some(newest);
        }
        let complete = joined && (reached || !self.interrupted || self.window_since(oldest));
        if joined && !complete && Some(oldest) > self.last_known && next.is_some() {
            self.oldest_fetched = Some(oldest);
            return next;
        }
        self.settle(complete);
        None
    }

    /// Everything held is at or above `oldest`, and older entries no longer fit.
    fn window_since(&self, oldest: i64) -> bool {
        let first = self.entries.keys().next().copied();
        self.entries.len() == MAX_ENTRIES && first > self.last_known && first >= Some(oldest)
    }

    fn settle(&mut self, complete: bool) {
        if complete {
            self.coverage = Coverage::Continuous;
            self.interrupted = false;
            self.last_known = None;
        } else {
            self.coverage = Coverage::Gap;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(ids: impl IntoIterator<Item = i64>) -> Vec<(i64, ())> {
        ids.into_iter().map(|id| (id, ())).collect()
    }

    fn cursor() -> Option<String> {
        Some("older".into())
    }

    /// Synced up to fill 100, then cut off and back with a snapshot from `stream_from` on.
    fn resumed(stream_from: Option<i64>) -> History<()> {
        let mut history = History::new();
        history.begin(1);
        history.merge_page(1, page([100, 99]), cursor());
        assert_eq!(history.coverage, Coverage::Continuous);
        history.interrupt();
        history.resume(stream_from);
        history.begin(2);
        history
    }

    #[test]
    fn backfill_pages_until_the_last_known_entry() {
        let mut history = resumed(Some(150));

        assert_eq!(
            history.merge_page(2, page(130..=160), cursor()),
            cursor(),
            "not there yet"
        );
        assert_eq!(history.coverage, Coverage::Syncing);
        assert_eq!(history.merge_page(2, page(99..130), cursor()), None);
        assert_eq!(history.coverage, Coverage::Continuous);
        assert_eq!(history.entries.len(), 62);
    }

    #[test]
    fn rest_that_cannot_reach_the_last_known_entry_is_a_gap() {
        for (name, ids, next) in [
            ("empty page", vec![], None),
            ("empty page with a cursor", vec![], cursor()),
            ("ends early", vec![120, 110], None),
            ("skips the known fill", vec![120, 99], None),
            ("trails the stream", vec![140, 120, 100], None),
        ] {
            let mut history = resumed(Some(150));
            assert_eq!(history.merge_page(2, page(ids), next), None, "{name}");
            assert_eq!(history.coverage, Coverage::Gap, "{name}");
        }
    }

    #[test]
    fn empty_rest_does_not_confirm_an_idle_account_after_an_interruption() {
        let mut history = History::<()>::new();
        history.begin(1);
        history.merge_page(1, vec![], None);
        assert_eq!(history.coverage, Coverage::Continuous);

        history.interrupt();
        history.begin(2);
        history.merge_page(2, vec![], None);
        assert_eq!(history.coverage, Coverage::Gap);
    }

    #[test]
    fn gap_survives_another_interruption_until_a_later_backfill_closes_it() {
        let mut history = resumed(Some(150));
        history.insert(150, ());
        history.merge_page(2, page([120]), None);
        history.interrupt();
        history.resume(Some(200));
        history.begin(3);
        // Reaching 150 is not enough: the hole starts at 100.
        history.merge_page(3, page([200, 150]), None);
        assert_eq!(history.coverage, Coverage::Gap);

        history.begin(4);
        history.merge_page(4, page(100..=200), cursor());
        assert_eq!(history.coverage, Coverage::Continuous);
    }

    #[test]
    fn first_sync_trailing_the_stream_is_a_gap_below_the_stream() {
        let mut history = History::new();
        history.resume(Some(150));
        history.begin(1);
        history.merge_page(1, page([120, 110]), cursor());
        assert_eq!(history.coverage, Coverage::Gap);

        history.begin(2);
        history.merge_page(2, page(120..=160), cursor());
        assert_eq!(history.coverage, Coverage::Continuous);
    }

    #[test]
    fn superseded_backfill_adds_entries_but_settles_nothing() {
        let mut history = resumed(Some(100));

        assert_eq!(history.merge_page(1, page([105, 100]), cursor()), None);
        assert_eq!(history.coverage, Coverage::Syncing);
        assert!(history.entries.contains_key(&105));
    }

    #[test]
    fn repeated_cursor_ends_the_backfill() {
        let mut history = resumed(None);

        assert_eq!(history.merge_page(2, page([200, 190]), cursor()), cursor());
        assert_eq!(history.merge_page(2, page([200, 190]), cursor()), None);
        assert_eq!(history.coverage, Coverage::Gap);
    }

    #[test]
    fn full_window_cannot_hide_a_skipped_checkpoint() {
        let mut history = History::new();
        history.begin(1);
        history.merge_page(1, page(1..=500), None);
        history.interrupt();
        history.resume(Some(600));
        history.begin(2);
        assert_eq!(history.merge_page(2, page(541..=600), cursor()), cursor());
        assert_eq!(history.merge_page(2, page(381..=480), cursor()), None);
        assert_eq!(history.coverage, Coverage::Gap);
    }

    #[test]
    fn first_activity_after_an_idle_disconnect_can_recover() {
        let mut history = History::new();
        history.interrupt();
        history.resume(Some(10));
        history.begin(1);
        assert_eq!(history.merge_page(1, page([10]), cursor()), cursor());
        assert_eq!(history.merge_page(1, page([9]), None), None);
        assert_eq!(history.coverage, Coverage::Continuous);
    }

    #[test]
    fn full_window_drops_the_oldest_and_ends_the_backfill() {
        let mut history = resumed(None);
        let newest = 1_000 + MAX_ENTRIES as i64;

        assert_eq!(history.merge_page(2, page(1_001..=newest), cursor()), None);
        assert_eq!(history.coverage, Coverage::Continuous);
        assert_eq!(history.entries.len(), MAX_ENTRIES);
        assert!(!history.insert(100, ()), "older than the window");
        assert!(!history.insert(newest, ()), "already held");
        assert_eq!(history.entries.keys().next(), Some(&1_001));
    }
}
