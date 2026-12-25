//! The folders the phone app sorts reviews into, like `Car Thoughts/Day 05/Long Form`.
//!
//! `folders.json` maps a share's id to its folder, the names joined by `/`. Whoever submits a cut
//! writes it (before `share.json`, so the cut is in its place when it is announced); the server only
//! reads it. A folder is there as long as a review is in it.

use std::collections::BTreeMap;

use crate::model::ShareRecord;
use crate::phone::lineage;
use crate::store::{ReviewDir, read_json};
use crate::text;

/// Deepest folder, and the longest name of one, that the phone is given.
const MAX_DEPTH: usize = 8;
const MAX_NAME: usize = 80;

/// A folder's names from the outside in; empty when there are none.
fn names(path: &str) -> Vec<String> {
    path.split('/').filter_map(|n| text::clean(n, MAX_NAME, true)).take(MAX_DEPTH).collect()
}

/// The folder of each of `shares` that has one. A cut nobody filed (submitted from FilmCraft's own
/// menu) goes where the newest filed version of the same edit is.
pub fn folders(d: &ReviewDir, shares: &[ShareRecord]) -> BTreeMap<String, Vec<String>> {
    let filed: BTreeMap<String, String> = read_json(&d.root().join("folders.json")).unwrap_or_default();
    let filed: BTreeMap<&str, Vec<String>> = filed.iter().map(|(id, p)| (id.as_str(), names(p))).filter(|(_, n)| !n.is_empty()).collect();
    let edit = |s: &ShareRecord| (s.project.clone(), lineage(&s.title).0);
    let mut by_edit = BTreeMap::new();
    let mut oldest_first: Vec<&ShareRecord> = shares.iter().collect();
    oldest_first.sort_by_key(|s| s.submitted());
    for s in oldest_first {
        if let Some(n) = filed.get(s.id.as_str()) {
            by_edit.insert(edit(s), n);
        }
    }
    shares.iter().filter_map(|s| Some((s.id.clone(), filed.get(s.id.as_str()).or_else(|| by_edit.get(&edit(s)).copied())?.clone()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::share;

    #[test]
    fn a_cut_is_in_its_own_folder_or_with_the_edits_earlier_version() {
        let t = tempfile::tempdir().unwrap();
        let d = ReviewDir::new(t.path());
        let cut = |id: &str, title: &str, at: i64| {
            let mut s = share(id);
            (s.title, s.created_unix) = (title.into(), at);
            s
        };
        let all = [cut("a1", "Day 05 v1", 10), cut("a2", "Day 05 v2", 20), cut("a3", "Day 05 v3", 30), cut("b1", "Day 05 hook v1", 40)];
        assert!(folders(&d, &all).is_empty(), "no list yet");
        std::fs::write(t.path().join("folders.json"), r#"{"a1":"Old","a2":" Car Thoughts //Day 05/Long Form/","gone":"X","b1":" / "}"#).unwrap();
        let f = folders(&d, &all);
        assert_eq!(f["a1"], ["Old"]);
        assert_eq!(f["a2"], ["Car Thoughts", "Day 05", "Long Form"]);
        assert_eq!(f["a3"], f["a2"], "v3 follows v2");
        assert!(!f.contains_key("b1") && f.len() == 3);
    }
}
