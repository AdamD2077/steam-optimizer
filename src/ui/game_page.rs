//! A game's page: the library down the left, then the banner, Play and
//! Optimize, and the game's achievements.


use crate::steam::achievements::Achievement;


#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Show {
    #[default]
    Locked,
    Unlocked,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Sort {
    /// Furthest along first.
    #[default]
    Closest,
    /// Held by the most players first.
    Easiest,
    /// Held by the fewest players first.
    Rarest,
    /// A to Z.
    Name,
    /// Most recently unlocked first.
    Newest,
    /// Least play time still needed first, by the AI's estimate.
    Shortest,
    /// Most play time still needed first.
    Longest,
}

impl Sort {
    pub(super) const ALL: [Sort; 7] = [
        Sort::Closest,
        Sort::Easiest,
        Sort::Shortest,
        Sort::Longest,
        Sort::Rarest,
        Sort::Name,
        Sort::Newest,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Sort::Closest => "Closest to finish",
            Sort::Easiest => "Easiest first",
            Sort::Rarest => "Rarest first",
            Sort::Name => "Name",
            Sort::Newest => "Newest unlock",
            Sort::Shortest => "Shortest first",
            Sort::Longest => "Longest first",
        }
    }
}

#[derive(Default)]
pub struct State {
    pub(super) show: Show,
    pub(super) sort: Sort,
}

/// Order for the list: pinned first, then by the chosen sort. `minutes` is
/// the AI's estimate of the play time an achievement still needs.
pub(super) fn order(
    sort: Sort,
    a: &Achievement,
    b: &Achievement,
    minutes: &dyn Fn(&Achievement) -> Option<u32>,
) -> std::cmp::Ordering {
    let percent = |x: &Achievement| x.global_percent.unwrap_or(-1.0);
    match sort {
        Sort::Closest => b
            .fraction()
            .total_cmp(&a.fraction())
            .then(percent(b).total_cmp(&percent(a))),
        Sort::Easiest => percent(b).total_cmp(&percent(a)),
        // Unknown figures go last here too.
        Sort::Rarest => match (a.global_percent, b.global_percent) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (x, y) => y.is_some().cmp(&x.is_some()),
        },
        Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        // Locked ones have no time and follow, closest first.
        Sort::Newest => b
            .unlocked_at
            .cmp(&a.unlocked_at)
            .then(b.fraction().total_cmp(&a.fraction())),
        // Ones without an estimate go last either way, closest first.
        Sort::Shortest | Sort::Longest => match (minutes(a), minutes(b)) {
            (Some(x), Some(y)) if sort == Sort::Shortest => x.cmp(&y),
            (Some(x), Some(y)) => y.cmp(&x),
            (None, None) => b.fraction().total_cmp(&a.fraction()),
            (x, y) => y.is_some().cmp(&x.is_some()),
        },
    }
}

/// "45 minutes", "31 hours".
pub(super) fn long_time(minutes: u64) -> String {
    match minutes {
        1 => "1 minute".to_owned(),
        0..60 => format!("{minutes} minutes"),
        60..90 => "1 hour".to_owned(),
        _ => format!("{} hours", (minutes + 30) / 60),
    }
}

/// How rare an achievement is, from the share of players who have it.
pub(super) fn rarity_word(percent: f32) -> &'static str {
    match percent {
        p if p < 5.0 => "VERY RARE",
        p if p < 20.0 => "RARE",
        p if p < 50.0 => "UNCOMMON",
        _ => "COMMON",
    }
}

/// "3,900" for a progress counter.
pub(super) fn count(value: f64) -> String {
    if value.fract() != 0.0 {
        return format!("{value:.1}");
    }
    let digits = format!("{}", value as i64);
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "38%", or one decimal for rare achievements.
pub(super) fn percent(p: f32) -> String {
    if p < 10.0 { format!("{p:.1}%") } else { format!("{p:.0}%") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, unlocked: bool, progress: Option<(f64, f64)>, percent: Option<f32>) -> Achievement {
        Achievement {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            hidden: false,
            icon: String::new(),
            icon_gray: String::new(),
            unlocked_at: unlocked.then_some(1),
            progress,
            global_percent: percent,
        }
    }

    fn sorted(sort: Sort, mut list: Vec<Achievement>) -> Vec<String> {
        // The AI's estimate: "near" needs 30 minutes, "rare" 600, the rest none.
        let minutes = |a: &Achievement| match a.id.as_str() {
            "near" => Some(30),
            "rare" => Some(600),
            _ => None,
        };
        list.sort_by(|a, b| order(sort, a, b, &minutes));
        list.into_iter().map(|a| a.id).collect()
    }

    #[test]
    fn sorts() {
        let list = || {
            vec![
                item("rare", false, None, Some(2.0)),
                item("near", false, Some((9.0, 10.0)), Some(20.0)),
                item("common", false, None, Some(80.0)),
                item("unknown", false, None, None),
            ]
        };
        assert_eq!(sorted(Sort::Closest, list()), ["near", "common", "rare", "unknown"]);
        assert_eq!(sorted(Sort::Easiest, list()), ["common", "near", "rare", "unknown"]);
        assert_eq!(sorted(Sort::Rarest, list()), ["rare", "near", "common", "unknown"]);
        assert_eq!(sorted(Sort::Name, list()), ["common", "near", "rare", "unknown"]);
        assert_eq!(sorted(Sort::Shortest, list()), ["near", "rare", "common", "unknown"]);
        assert_eq!(sorted(Sort::Longest, list()), ["rare", "near", "common", "unknown"]);
        let mut unlocks = list();
        unlocks[0].unlocked_at = Some(50);
        unlocks[2].unlocked_at = Some(90);
        assert_eq!(sorted(Sort::Newest, unlocks), ["common", "rare", "near", "unknown"]);
    }

    #[test]
    fn figures() {
        assert_eq!(count(3900.0), "3,900");
        assert_eq!(count(12.0), "12");
        assert_eq!(count(1_000_000.0), "1,000,000");
        assert_eq!(count(2.5), "2.5");
        assert_eq!(percent(38.4), "38%");
        assert_eq!(percent(7.9), "7.9%");
        assert_eq!(long_time(45), "45 minutes");
        assert_eq!(long_time(1860), "31 hours");
    }
}
