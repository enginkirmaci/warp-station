//! The session-only recent-results history: newest first, at most 100 lines.

/// Most recent result lines kept for the current session.
pub const HISTORY_LIMIT: usize = 100;

/// A newest-first list of converted result lines. It lives in memory for one
/// plugin session and is never written to disk.
#[derive(Debug, Default)]
pub struct History {
    items: Vec<String>,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    /// The stored lines, newest first.
    pub fn items(&self) -> &[String] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// The line at the current newest-first position.
    pub fn get(&self, index: usize) -> Option<&str> {
        self.items.get(index).map(String::as_str)
    }

    /// Records every line of one successful conversion. Batch order is
    /// preserved: the first result line ends up ahead of the last, both ahead
    /// of the previous history.
    pub fn record(&mut self, result: &str) {
        for line in result.lines().rev() {
            self.items.insert(0, line.to_string());
        }
        self.items.truncate(HISTORY_LIMIT);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_keeps_its_order_and_newest_results_come_first() {
        let mut history = History::new();
        assert!(history.items().is_empty());

        history.record("a\nb\nc");
        assert_eq!(history.items(), ["a", "b", "c"]);
        assert_eq!(history.get(0), Some("a"));
        assert_eq!(history.get(2), Some("c"));
        assert_eq!(history.get(3), None);

        history.record("d");
        assert_eq!(history.items(), ["d", "a", "b", "c"]);
        assert_eq!(history.get(0), Some("d"));
    }

    #[test]
    fn history_is_capped_at_one_hundred_lines() {
        let mut history = History::new();
        let batch: String = (0..120).map(|n| format!("line-{n}\n")).collect();
        history.record(&batch);

        assert_eq!(history.len(), HISTORY_LIMIT);
        assert_eq!(history.get(0), Some("line-0"));
        assert_eq!(history.get(99), Some("line-99"));
        assert_eq!(history.get(100), None);

        history.record("newest");
        assert_eq!(history.len(), HISTORY_LIMIT);
        assert_eq!(history.get(0), Some("newest"));
        assert_eq!(history.get(1), Some("line-0"));
        assert_eq!(history.get(99), Some("line-98"));
        assert_eq!(history.get(100), None);
    }

    #[test]
    fn an_empty_result_adds_no_history_and_clear_empties_it() {
        let mut history = History::new();
        history.record("");
        assert!(history.items().is_empty());

        history.record("one\ntwo");
        history.clear();
        assert!(history.items().is_empty());
        assert_eq!(history.len(), 0);
        assert_eq!(history.get(0), None);
    }

    #[test]
    fn interior_blank_result_lines_are_kept_like_the_old_list() {
        let mut history = History::new();
        history.record("a\n\nb");
        assert_eq!(history.items(), ["a", "", "b"]);
    }
}
