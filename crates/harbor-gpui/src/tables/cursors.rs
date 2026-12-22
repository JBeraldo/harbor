use super::{Arc, PageCursor};
use std::collections::BTreeMap;

const MAX_CURSORS: usize = 32;
const BYTE_LIMIT: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct Cursors(BTreeMap<u64, Arc<PageCursor>>);

impl Cursors {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn get(&self, position: u64) -> Option<Arc<PageCursor>> {
        self.0.get(&position).cloned()
    }

    // A missing boundary uses OFFSET. Keep recent boundaries when a single
    // unusually wide sort key would otherwise evict the entire history.
    pub fn advance(&mut self, offset: u64, next_offset: Option<u64>, next: Option<PageCursor>) {
        self.0.retain(|&pos, _| pos <= offset);
        let Some((position, next)) = next_offset
            .zip(next)
            .filter(|(_, c)| c.retained_bytes() <= BYTE_LIMIT)
        else {
            return;
        };
        self.0.insert(position, Arc::new(next));
        let mut bytes: usize = self.0.values().map(|c| c.retained_bytes()).sum();
        while self.0.len() > MAX_CURSORS || bytes > BYTE_LIMIT {
            let (_, oldest) = self.0.pop_first().unwrap();
            bytes -= oldest.retained_bytes();
        }
    }
}

#[test]
fn bounded_history_handles_large_keys_and_backtracking() {
    fn cursor(n: usize) -> Option<PageCursor> {
        Some(
            serde_json::from_value(serde_json::json!({
                "order":[["id",false]],"values":[{"type":"int","value":"1".repeat(n)}]
            }))
            .unwrap(),
        )
    }
    let mut history = Cursors::default();
    for offset in 0..=32 {
        history.advance(offset, Some(offset + 1), cursor(1));
    }
    assert!(history.get(1).is_none());
    assert!(history.get(2).is_some());
    history.advance(2, Some(3), cursor(BYTE_LIMIT));
    assert!(history.get(3).is_none());
    assert!(history.get(2).is_some());
    history.advance(2, Some(3), cursor(BYTE_LIMIT / 2));
    history.advance(3, Some(4), cursor(BYTE_LIMIT / 2));
    assert!(history.get(3).is_none());
    assert!(history.get(4).is_some());
}

// Offset navigation must survive key eviction and workspace Back/Forward.
// Store only exceptions to the requested page size, without retaining keys.
#[derive(Clone, Default)]
pub(super) struct PageTrail {
    pub index: u64,
    short: Vec<(u64, u64)>,
}

impl PageTrail {
    pub fn previous(&self, offset: u64, size: u64) -> u64 {
        match self.short.last() {
            Some(&(start, end)) if end == offset => start,
            _ => offset.saturating_sub(size),
        }
    }

    pub fn moved(&mut self, from: u64, to: u64, size: u64) {
        if to == 0 {
            *self = Self::default();
        } else if to > from {
            self.index += 1;
            if to - from < size {
                self.short.push((from, to));
            }
        } else if to < from {
            self.index -= 1;
            if self.short.last() == Some(&(to, from)) {
                self.short.pop();
            }
        }
    }
}

#[test]
fn previous_uses_actual_boundaries_after_cursor_eviction() {
    let mut trail = PageTrail::default();
    let mut offsets = vec![0];
    for count in [50, 9, 50, 11].into_iter().cycle().take(80) {
        let from = *offsets.last().unwrap();
        offsets.push(from + count);
        trail.moved(from, from + count, 50);
    }
    for pair in offsets.windows(2).rev() {
        assert_eq!(trail.previous(pair[1], 50), pair[0]);
        trail.moved(pair[1], pair[0], 50);
    }
    assert_eq!(trail.index, 0);
    assert!(trail.short.is_empty());
}
