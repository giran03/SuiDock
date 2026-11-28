//! Merges the providers' items into one list (best score first, ties in provider order,
//! one row per id) and the frecency bonus that learns what you open.

use std::collections::HashSet;

use super::item::Item;

const DAY: f64 = 86_400.0;
/// The bonus halves every 14 days without use.
const HALF_LIFE_DAYS: f64 = 14.0;
const WEIGHT: f64 = 400.0;

pub fn rank(mut items: Vec<Item>, limit: usize) -> Vec<Item> {
    // Stable, so equal scores keep the order the providers produced them in.
    items.sort_by_key(|i| std::cmp::Reverse(i.score));
    let mut seen = HashSet::new();
    items.retain(|i| seen.insert(i.id.clone()));
    items.truncate(limit);
    items
}

/// Bonus for an item used `uses` times, last at `last` (unix seconds; None for counts
/// carried over from before times were kept, treated as two weeks old).
pub fn frecency(uses: u32, last: Option<i64>, now: i64) -> i32 {
    if uses == 0 {
        return 0;
    }
    let days = match last {
        Some(t) => ((now - t).max(0) as f64) / DAY,
        None => HALF_LIFE_DAYS,
    };
    let decay = 0.5f64.powf(days / HALF_LIFE_DAYS);
    (WEIGHT * (1.0 + uses as f64).ln() * decay).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::item::{Action, Icon};

    fn it(id: &str, score: i32) -> Item {
        Item::new(id, id, "", Icon::sym("apps"), Action::Open(id.into())).score(score)
    }

    #[test]
    fn best_first_ties_keep_order_and_limit() {
        let out = rank(vec![it("a", 1), it("b", 5), it("c", 5), it("d", 9)], 3);
        let ids: Vec<&str> = out.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["d", "b", "c"]);
        assert!(rank(Vec::new(), 8).is_empty());
    }

    #[test]
    fn duplicates_keep_the_best() {
        let out = rank(vec![it("a", 1), it("a", 7), it("b", 3)], 8);
        let got: Vec<(&str, i32)> = out.iter().map(|i| (i.id.as_str(), i.score)).collect();
        assert_eq!(got, [("a", 7), ("b", 3)]);
    }

    #[test]
    fn frecency_grows_with_use_and_fades_with_time() {
        let now = 1_000_000_000;
        assert_eq!(frecency(0, Some(now), now), 0);
        let once = frecency(1, Some(now), now);
        let often = frecency(20, Some(now), now);
        assert!(often > once && once > 0);
        let old = frecency(20, Some(now - 14 * 86_400), now);
        assert!((old - often / 2).abs() <= 1, "{old} vs {often}");
        assert_eq!(frecency(20, None, now), old);
        // Never beats a better fuzzy tier (prefix 8 000 vs word start 6 000) on its own.
        assert!(frecency(10_000, Some(now), now) < 4_000);
    }
}
