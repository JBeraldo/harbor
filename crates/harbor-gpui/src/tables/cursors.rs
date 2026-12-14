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
    pub fn advance(&mut self, offset: u64, page_size: usize, next: Option<PageCursor>) {
        self.0.retain(|&pos, _| pos <= offset);
        let Some(next) = next.filter(|c| c.retained_bytes() <= BYTE_LIMIT) else {
            return;
        };
        self.0.insert(offset + page_size as u64, Arc::new(next));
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
        history.advance(offset, 1, cursor(1));
    }
    assert!(history.get(1).is_none());
    assert!(history.get(2).is_some());
    history.advance(2, 1, cursor(BYTE_LIMIT));
    assert!(history.get(3).is_none());
    assert!(history.get(2).is_some());
    history.advance(2, 1, cursor(BYTE_LIMIT / 2));
    history.advance(3, 1, cursor(BYTE_LIMIT / 2));
    assert!(history.get(3).is_none());
    assert!(history.get(4).is_some());
}
