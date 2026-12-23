// What the pages with a list beside its open item share. The templates of
// the same parts are in split.html, and split.js moves between the items.

// How an item stands: an icon and a word, and a color that says no more than
// they do.
#[derive(Clone, Copy)]
pub(super) struct Mark {
    pub(super) icon: &'static str,
    pub(super) word: &'static str,
    pub(super) class: &'static str,
}

// How long an item still waits. split.js counts it down to `at`.
pub(super) struct Left {
    pub(super) label: String,
    pub(super) at: i64,
}

impl Left {
    pub(super) fn of(now: i64, at: i64) -> Left {
        let label = match at - now {
            s if s < 60 => "under 1 min left".to_string(),
            s if s < 3600 => format!("{} min left", s / 60),
            s => format!("{} h left", s / 3600),
        };
        Left { label, at }
    }
}

// What opens after an answer to `this`: the one below it, else the first
// other one that waits.
pub(super) fn after<T: PartialEq + Clone>(all: &[T], this: &T) -> Option<T> {
    let at = all.iter().position(|x| x == this);
    at.and_then(|i| all.get(i + 1))
        .or_else(|| all.iter().find(|x| *x != this))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_item_is_the_one_below_and_then_the_first() {
        assert_eq!(after(&[1, 2, 3], &2), Some(3));
        assert_eq!(after(&[1, 2, 3], &3), Some(1));
        assert_eq!(after(&[1, 2], &9), Some(1));
        assert_eq!(after(&[1], &1), None);
        assert_eq!(after::<i64>(&[], &1), None);
    }

    #[test]
    fn the_time_left_is_never_a_zero() {
        let label = |s: i64| Left::of(100, 100 + s).label;
        assert_eq!(label(59), "under 1 min left");
        assert_eq!(label(60), "1 min left");
        assert_eq!(label(3599), "59 min left");
        assert_eq!(label(7200), "2 h left");
    }
}
