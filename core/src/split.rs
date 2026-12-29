//! Split view: the rules for two tabs that are shown side by side. No widgets here.
use serde_json::Value;

/// Where a tab goes so that the left one of a pair is directly before the right one, given the
/// positions of both and which of them stays where it is: the side to move, and its new position.
pub fn beside(left: i32, right: i32, stays: usize) -> Option<(usize, i32)> {
    if right == left + 1 {
        None
    } else if stays == 0 {
        // Taking the right one out from before the left one moves that one down a place.
        Some((1, if right < left { left } else { left + 1 }))
    } else {
        Some((0, if left < right { right - 1 } else { right }))
    }
}

/// The pairs among the tabs of a saved window: the positions of both tabs, and the left one's
/// share of the width. A pair that lost a tab, as a blank one is not saved, is no pair.
pub fn saved_pairs(tabs: &[Value]) -> Vec<(usize, usize, f64)> {
    let mut pairs = vec![];
    for (i, tab) in tabs.iter().enumerate() {
        let Some(id) = tab["split"].as_u64() else { continue };
        let with: Vec<_> = tabs.iter().enumerate().filter(|(_, t)| t["split"].as_u64() == Some(id)).map(|(j, _)| j).collect();
        if let [first, second] = with[..]
            && first == i
        {
            pairs.push((first, second, tab["split_share"].as_f64().unwrap_or(0.5).clamp(0.1, 0.9)));
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_right_tab_goes_directly_after_the_left_one() {
        assert_eq!(beside(3, 4, 0), None);
        // The left one stays: the right one comes to it, from after or from before.
        assert_eq!(beside(1, 5, 0), Some((1, 2)));
        assert_eq!(beside(5, 1, 0), Some((1, 5)));
        // The right one stays.
        assert_eq!(beside(1, 5, 1), Some((0, 4)));
        assert_eq!(beside(5, 1, 1), Some((0, 1)));
        assert_eq!(beside(4, 3, 1), Some((0, 3)));
    }

    #[test]
    fn saved_pairs_need_both_tabs() {
        let tabs = json!([
            { "uri": "a", "split": 1, "split_share": 0.3 },
            { "uri": "b", "split": 1 },
            { "uri": "c" },
            { "uri": "d", "split": 0 },
            { "uri": "e", "split": 2, "split_share": 7 },
            { "uri": "f", "split": 2 },
            { "uri": "g", "split": 3 },
            { "uri": "h", "split": 3 },
            { "uri": "i", "split": 3 },
        ]);
        assert_eq!(saved_pairs(tabs.as_array().unwrap()), [(0, 1, 0.3), (4, 5, 0.9)]);
        assert!(saved_pairs(&[]).is_empty());
    }
}
