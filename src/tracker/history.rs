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
    /// Newest entries by upstream ID, oldest first. At most 500.
    pub entries: BTreeMap<i64, T>,
    /// Whether `entries` can be trusted to have no hole.
    pub coverage: Coverage,
    /// Stream coverage broke, so a backfill has to reach `last_known` again.
    interrupted: bool,
    last_known: Option<i64>,
    /// Newest snapshot ID so far, which REST has to reach before the two join.
    /// A quiet market can have a much older last fill.
    stream_from: Option<i64>,
    /// Oldest streamed entry REST has not confirmed yet. Only the REST copy carries realized PnL.
    unconfirmed: Option<i64>,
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
            unconfirmed: None,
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

    /// Takes a streamed entry. Returns whether it is new and recent enough to keep.
    pub(super) fn insert(&mut self, id: i64, entry: T) -> bool {
        let kept = self.keep(id, entry);
        if kept {
            self.unconfirmed = Some(self.unconfirmed.map_or(id, |oldest| oldest.min(id)));
        }
        kept
    }

    fn keep(&mut self, id: i64, entry: T) -> bool {
        if self.entries.contains_key(&id) {
            return false;
        }
        self.entries.insert(id, entry);
        if self.entries.len() > MAX_ENTRIES {
            self.entries.pop_first();
        }
        self.entries.contains_key(&id)
    }

    /// The stream restarted with a snapshot up to `newest`. An empty or older snapshot
    /// does not lower what REST still has to reach after an earlier interruption.
    pub(super) fn resume(&mut self, newest: Option<i64>) {
        self.stream_from = self.stream_from.max(newest);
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
        let continuous = self.coverage == Coverage::Continuous;
        let floor = self.oldest();
        for (id, entry) in page {
            // Only REST carries realized PnL, so its copy replaces a streamed one.
            match self.entries.get_mut(&id) {
                Some(held) => *held = entry,
                // Nothing proves a page below a continuous history joins it.
                None if continuous && Some(id) < floor => {}
                None => _ = self.keep(id, entry),
            }
        }
        if run != self.run {
            return None;
        }
        if continuous {
            return self.confirm(oldest, next);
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

    /// On a continuous history, pages on until REST has replaced every streamed entry still held.
    fn confirm(&mut self, oldest: Option<i64>, next: Option<String>) -> Option<String> {
        let unconfirmed = self.unconfirmed?;
        // Entries that fell out of the window need no confirming.
        let target = Some(unconfirmed).max(self.oldest());
        let descending = self
            .oldest_fetched
            .is_none_or(|previous| oldest < Some(previous));
        if oldest.is_some() && oldest > target && descending && next.is_some() {
            self.oldest_fetched = oldest;
            return next;
        }
        // An empty page confirmed nothing, so the next reconciliation tries again.
        if oldest.is_some() {
            self.unconfirmed = None;
        }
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

    /// Synced up to fill 100.
    fn synced() -> History<()> {
        let mut history = History::new();
        history.begin(1);
        history.merge_page(1, page([100, 99]), cursor());
        history
    }

    /// Synced up to fill 100, then cut off and back with a snapshot from `stream_from` on.
    fn resumed(stream_from: Option<i64>) -> History<()> {
        let mut history = synced();
        history.interrupt();
        history.resume(stream_from);
        history.begin(2);
        history
    }

    mod backfill_of_a_new_account {
        use super::*;

        /// Synced an account that has no entries.
        fn idle() -> History<()> {
            let mut history = History::new();
            history.begin(1);
            history.merge_page(1, vec![], None);
            history
        }

        /// REST ended at 120 while the stream already started from 150.
        fn trailing() -> History<()> {
            let mut history = History::new();
            history.resume(Some(150));
            history.begin(1);
            history.merge_page(1, page([120, 110]), cursor());
            history
        }

        #[test]
        fn is_continuous_after_one_page() {
            assert_eq!(synced().coverage, Coverage::Continuous);
        }

        #[test]
        fn is_continuous_when_an_idle_account_has_no_entries() {
            assert_eq!(idle().coverage, Coverage::Continuous);
        }

        #[test]
        fn leaves_a_gap_when_rest_trails_the_stream() {
            assert_eq!(trailing().coverage, Coverage::Gap);
        }

        #[test]
        fn gap_below_the_stream_closes_once_rest_catches_up() {
            let mut history = trailing();
            history.begin(2);
            history.merge_page(2, page(120..=160), cursor());
            assert_eq!(history.coverage, Coverage::Continuous);
        }

        #[test]
        fn empty_page_after_an_interruption_is_a_gap_even_for_an_idle_account() {
            let mut history = idle();
            history.interrupt();
            history.begin(2);
            history.merge_page(2, vec![], None);
            assert_eq!(history.coverage, Coverage::Gap);
        }

        #[test]
        fn recovers_the_first_activity_after_an_idle_disconnect() {
            let mut history = History::new();
            history.interrupt();
            history.resume(Some(10));
            history.begin(1);

            let first = history.merge_page(1, page([10]), cursor());
            let last = history.merge_page(1, page([9]), None);

            assert_eq!(
                (first, last, history.coverage),
                (cursor(), None, Coverage::Continuous)
            );
        }
    }

    mod backfill_after_an_interruption {
        use super::*;

        /// Interrupted again at 150 while the hole above 100 was still open.
        fn interrupted_twice() -> History<()> {
            let mut history = resumed(Some(150));
            history.insert(150, ());
            history.merge_page(2, page([120]), None);
            history.interrupt();
            history.resume(Some(200));
            history.begin(3);
            // Reaching 150 is not enough: the hole starts at 100.
            history.merge_page(3, page([200, 150]), None);
            history
        }

        #[test]
        fn continues_before_the_last_known_entry() {
            let mut history = resumed(Some(150));
            let next = history.merge_page(2, page(130..=160), cursor());
            assert_eq!((next, history.coverage), (cursor(), Coverage::Syncing));
        }

        #[test]
        fn ends_continuous_at_the_last_known_entry() {
            let mut history = resumed(Some(150));
            history.merge_page(2, page(130..=160), cursor());
            let next = history.merge_page(2, page(99..130), cursor());
            assert_eq!((next, history.coverage), (None, Coverage::Continuous));
        }

        #[test]
        fn keeps_the_entries_of_every_page() {
            let mut history = resumed(Some(150));
            history.merge_page(2, page(130..=160), cursor());
            history.merge_page(2, page(99..130), cursor());
            assert_eq!(history.entries.len(), 62);
        }

        #[test]
        fn ends_with_a_gap_when_rest_cannot_reach_the_last_known_entry() {
            for (name, ids, next) in [
                ("empty page", vec![], None),
                ("empty page with a cursor", vec![], cursor()),
                ("ends early", vec![120, 110], None),
                ("skips the known fill", vec![120, 99], None),
                ("trails the stream", vec![140, 120, 100], None),
            ] {
                let mut history = resumed(Some(150));
                let next = history.merge_page(2, page(ids), next);
                assert_eq!((next, history.coverage), (None, Coverage::Gap), "{name}");
            }
        }

        #[test]
        fn leaves_a_gap_from_before_an_earlier_interruption() {
            assert_eq!(interrupted_twice().coverage, Coverage::Gap);
        }

        #[test]
        fn closes_an_older_gap_by_reaching_its_start() {
            let mut history = interrupted_twice();
            history.begin(4);
            history.merge_page(4, page(100..=200), cursor());
            assert_eq!(history.coverage, Coverage::Continuous);
        }

        #[test]
        fn settles_nothing_once_superseded() {
            let mut history = resumed(Some(100));
            let next = history.merge_page(1, page([105, 100]), cursor());
            assert_eq!((next, history.coverage), (None, Coverage::Syncing));
        }

        #[test]
        fn still_adds_entries_once_superseded() {
            let mut history = resumed(Some(100));
            history.merge_page(1, page([105, 100]), cursor());
            assert!(
                history.entries.contains_key(&105),
                "{:?}",
                history.entries.keys()
            );
        }

        #[test]
        fn ends_with_a_gap_when_the_cursor_repeats_a_page() {
            let mut history = resumed(None);

            let first = history.merge_page(2, page([200, 190]), cursor());
            let repeated = history.merge_page(2, page([200, 190]), cursor());

            assert_eq!(
                (first, repeated, history.coverage),
                (cursor(), None, Coverage::Gap)
            );
        }

        #[test]
        fn ends_with_a_gap_when_a_full_window_skips_the_last_known_entry() {
            let mut history = History::new();
            history.begin(1);
            history.merge_page(1, page(1..=500), None);
            history.interrupt();
            history.resume(Some(600));
            history.begin(2);

            let first = history.merge_page(2, page(541..=600), cursor());
            let skipping = history.merge_page(2, page(381..=480), cursor());

            assert_eq!(
                (first, skipping, history.coverage),
                (cursor(), None, Coverage::Gap)
            );
        }
    }

    mod full_window {
        use super::*;

        const NEWEST: i64 = 1_000 + MAX_ENTRIES as i64;

        /// Holds 1001 to `NEWEST`.
        fn full() -> History<()> {
            let mut history = resumed(None);
            history.merge_page(2, page(1_001..=NEWEST), cursor());
            history
        }

        #[test]
        fn ends_the_backfill_as_continuous() {
            let mut history = resumed(None);
            let next = history.merge_page(2, page(1_001..=NEWEST), cursor());
            assert_eq!((next, history.coverage), (None, Coverage::Continuous));
        }

        #[test]
        fn drops_the_oldest_entries() {
            let history = full();
            assert_eq!(
                (history.entries.len(), history.entries.keys().next()),
                (MAX_ENTRIES, Some(&1_001))
            );
        }

        #[test]
        fn refuses_an_entry_older_than_the_window() {
            let mut history = full();
            let inserted = history.insert(100, ());
            assert_eq!(
                (inserted, history.entries.keys().next()),
                (false, Some(&1_001))
            );
        }

        #[test]
        fn refuses_an_entry_already_held() {
            let mut history = full();
            let inserted = history.insert(NEWEST, ());
            assert_eq!(
                (inserted, history.entries.keys().next()),
                (false, Some(&1_001))
            );
        }
    }

    mod reconciliation {
        use super::*;

        #[test]
        fn empty_snapshot_does_not_lower_what_rest_has_to_reach() {
            let mut history = resumed(Some(140));
            history.merge_page(2, vec![], None);
            history.interrupt();
            history.resume(None);
            history.begin(3);

            history.merge_page(3, page([100, 99]), None);

            assert_eq!(history.coverage, Coverage::Gap, "nothing joined 100 to 140");
        }

        #[test]
        fn continuous_history_ignores_a_page_below_it() {
            let mut history = synced();
            history.begin(2);

            history.merge_page(2, page([50, 49]), None);

            let held: Vec<_> = history.entries.keys().copied().collect();
            assert_eq!(held, [99, 100]);
        }

        #[test]
        fn pages_on_until_every_streamed_entry_has_its_rest_copy() {
            let mut history = synced();
            for id in 101..=103 {
                history.insert(id, ());
            }
            history.begin(2);

            let first = history.merge_page(2, page([103, 102]), cursor());
            let last = history.merge_page(2, page([101, 100]), cursor());

            assert_eq!((first, last), (cursor(), None));
        }

        #[test]
        fn asks_for_one_page_when_nothing_streamed_since() {
            let mut history = synced();
            history.begin(2);

            let next = history.merge_page(2, page([100]), cursor());

            assert_eq!(next, None);
        }
    }
}
