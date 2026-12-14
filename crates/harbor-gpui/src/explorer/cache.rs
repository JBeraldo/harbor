use super::{App, Catalog, Explorer, HashMap, HashSet};

const CATALOG_BUDGET: usize = 16 * 1024 * 1024;

impl Explorer {
    pub(super) fn trim_catalogs(&mut self, cx: &App) {
        // Search temporarily expands even collapsed databases.
        if !self.search.read(cx).value().trim().is_empty() {
            return;
        }
        let active = self.connection.as_ref().and_then(|c| c.database.as_deref());
        trim(&mut self.catalogs, active, &self.hidden, CATALOG_BUDGET);
    }
}

fn trim(
    catalogs: &mut HashMap<String, Catalog>,
    active: Option<&str>,
    hidden: &HashSet<String>,
    limit: usize,
) {
    let mut total: usize = catalogs.values().map(|c| c.bytes).sum();
    if total <= limit {
        return;
    }
    let mut candidates: Vec<_> = catalogs
        .iter()
        .filter(|(db, c)| {
            !c.loading
                && c.bytes > 0
                && Some(db.as_str()) != active
                && (!c.expanded || hidden.contains(*db))
        })
        .map(|(db, c)| (c.last_used, db.clone()))
        .collect();
    candidates.sort_unstable();
    for (_, db) in candidates {
        if total <= limit {
            break;
        }
        if let Some(c) = catalogs.remove(&db) {
            total -= c.bytes;
        }
    }
}

#[test]
fn trims_oldest_inactive_payloads_and_keeps_live_catalogs() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut catalogs: HashMap<String, _> = ["old", "hidden", "open", "active", "loading"]
        .into_iter()
        .enumerate()
        .map(|(i, db)| {
            (
                db.into(),
                Catalog {
                    bytes: 100,
                    last_used: Some(now + Duration::from_secs(i as u64)),
                    expanded: matches!(db, "hidden" | "open"),
                    loading: db == "loading",
                    ..Default::default()
                },
            )
        })
        .collect();
    let hidden = HashSet::from(["hidden".into()]);
    trim(&mut catalogs, Some("active"), &hidden, 400);
    assert_eq!(catalogs.len(), 4);
    assert!(!catalogs.contains_key("old"));
    trim(&mut catalogs, Some("active"), &hidden, 0);
    assert_eq!(catalogs.len(), 3);
    assert!(!catalogs.contains_key("hidden"));
}
