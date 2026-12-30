//! Which pages of a document somebody wants, as people write it.

/// What "1-3, 5" stands for: the first page and the last of each part, counted from 0. A side that
/// is left out goes to that end. Empty for all pages, which is what no text means as well; `None`
/// for what is no list of pages.
pub fn ranges(text: &str) -> Option<Vec<(u32, u32)>> {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("all") {
        return Some(Vec::new());
    }
    let number = |text: &str| text.trim().parse::<u32>().ok().filter(|number| *number > 0);
    let range = |part: &str| {
        let (first, last) = match part.split_once(['-', '–']) {
            None => (number(part)?, number(part)?),
            Some((first, last)) if first.trim().is_empty() => (1, number(last)?),
            Some((first, last)) if last.trim().is_empty() => (number(first)?, u32::MAX),
            Some((first, last)) => (number(first)?, number(last)?),
        };
        (first <= last).then(|| (first - 1, last - 1))
    };
    text.split([',', ';']).map(range).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_read_as_people_write_them() {
        let last = u32::MAX - 1;
        for (text, pages) in [
            ("", &[][..]),
            (" All ", &[]),
            ("5", &[(4, 4)]),
            ("1-3, 5", &[(0, 2), (4, 4)]),
            ("2–4;7-", &[(1, 3), (6, last)]),
            ("-3", &[(0, 2)]),
            (" 1 - 1 ", &[(0, 0)]),
        ] {
            assert_eq!(ranges(text).as_deref(), Some(pages), "{text:?}");
        }
        for odd in ["0", "3-1", "a", "1,,2", "1,", "-", "1-2-3", "1.5", "-0", "99999999999"] {
            assert_eq!(ranges(odd), None, "{odd:?}");
        }
    }
}
