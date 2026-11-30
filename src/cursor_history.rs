//! Bounded backward navigation without limiting forward browsing.
const RETAINED_PAGES: usize = 100;

pub(crate) struct CursorHistory<T> {
    first: usize,
    cursors: Vec<Option<T>>,
}
impl<T> Default for CursorHistory<T> {
    fn default() -> Self {
        Self {
            first: 0,
            cursors: vec![None],
        }
    }
}
impl<T> CursorHistory<T> {
    pub fn first(&self) -> usize {
        self.first
    }
    pub fn get(&self, page: usize) -> Option<&Option<T>> {
        self.cursors.get(page.checked_sub(self.first)?)
    }
    /// Call only after a successful page response; errors retain navigation state.
    pub fn record(&mut self, page: usize, cursor: Option<T>, reset: bool) {
        if reset {
            *self = Self::default();
        }
        let Some(offset) = page.checked_sub(self.first) else {
            return;
        };
        if offset > self.cursors.len() {
            return;
        }
        self.cursors.truncate(offset);
        self.cursors.push(cursor);
        let excess = self.cursors.len().saturating_sub(RETAINED_PAGES);
        if excess > 0 {
            self.cursors.drain(..excess);
            self.first += excess;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forward_browsing_slides_backward_history_and_reset_restores_first_page() {
        let mut history = CursorHistory::default();
        for page in 1..=150 {
            history.record(page, Some(page), false);
            assert!(history.cursors.len() <= RETAINED_PAGES);
            assert_eq!(history.get(page), Some(&Some(page)));
        }
        assert_eq!(history.first(), 51);
        assert!(history.get(50).is_none());
        for page in (51..150).rev() {
            let cursor = *history.get(page).unwrap();
            history.record(page, cursor, false);
            assert_eq!(history.get(page), Some(&Some(page)));
        }
        assert_eq!(history.cursors.len(), 1);
        history.record(52, Some(52), false);
        assert_eq!(history.get(52), Some(&Some(52)));
        history.record(0, None, true);
        assert_eq!(history.first(), 0);
        assert_eq!(history.get(0), Some(&None));
        assert!(history.get(1).is_none());
    }
}
