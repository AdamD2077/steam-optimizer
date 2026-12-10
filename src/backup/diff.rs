//! A small line diff for showing one config edit.
//!
//! An edit replaces a single piece of text, so everything before and after
//! it is identical. Trimming the common lines from both ends leaves exactly
//! the changed block, which avoids needing a general diff algorithm.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Context,
    Removed,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// Lines of `before` and `after` around the change, with up to `context`
/// unchanged lines on each side. `before` is `None` for a new file.
pub fn diff(before: Option<&str>, after: &str, context: usize) -> Vec<DiffLine> {
    let old: Vec<&str> = before.map(|b| b.lines().collect()).unwrap_or_default();
    let new: Vec<&str> = after.lines().collect();

    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();

    if prefix == old.len() && prefix == new.len() {
        return Vec::new(); // identical
    }

    let line = |kind, text: &&str| DiffLine {
        kind,
        text: (*text).to_owned(),
    };
    let mut out = Vec::new();
    out.extend(old[prefix.saturating_sub(context)..prefix].iter().map(|t| line(DiffKind::Context, t)));
    out.extend(old[prefix..old.len() - suffix].iter().map(|t| line(DiffKind::Removed, t)));
    out.extend(new[prefix..new.len() - suffix].iter().map(|t| line(DiffKind::Added, t)));
    let tail_start = old.len() - suffix;
    let tail_end = (tail_start + context).min(old.len());
    out.extend(old[tail_start..tail_end].iter().map(|t| line(DiffKind::Context, t)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use DiffKind::{Added, Context, Removed};

    fn show(lines: &[DiffLine]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                let sign = match l.kind {
                    Context => ' ',
                    Removed => '-',
                    Added => '+',
                };
                format!("{sign}{}", l.text)
            })
            .collect()
    }

    #[test]
    fn shows_the_changed_line_with_context() {
        let before = "[Graphics]\nA=1\nShadows=1\nB=2\nC=3\nD=4\n";
        let after = before.replace("Shadows=1", "Shadows=3");
        assert_eq!(
            show(&diff(Some(before), &after, 2)),
            [" [Graphics]", " A=1", "-Shadows=1", "+Shadows=3", " B=2", " C=3"]
        );
        assert_eq!(show(&diff(Some(before), &after, 0)), ["-Shadows=1", "+Shadows=3"]);
    }

    #[test]
    fn handles_added_and_removed_lines() {
        let before = "[Graphics]\nA=1\n";
        assert_eq!(
            show(&diff(Some(before), "[Graphics]\nNew=1\nA=1\n", 1)),
            [" [Graphics]", "+New=1", " A=1"]
        );
        assert_eq!(
            show(&diff(Some("A=1\nB=2\nC=3\n"), "A=1\nC=3\n", 1)),
            [" A=1", "-B=2", " C=3"]
        );
        // Repeated lines must not be counted as both prefix and suffix.
        assert_eq!(show(&diff(Some("x\nx\n"), "x\nx\nx\n", 0)), ["+x"]);
        assert_eq!(show(&diff(Some("x\nx\nx\n"), "x\n", 0)), ["-x", "-x"]);
    }

    #[test]
    fn a_new_file_is_all_additions_and_identical_text_is_empty() {
        assert_eq!(show(&diff(None, "a = 1\nb = 2\n", 3)), ["+a = 1", "+b = 2"]);
        assert!(diff(Some("same\n"), "same\n", 3).is_empty());
        assert!(diff(None, "", 3).is_empty());
    }

    #[test]
    fn change_at_the_edges_of_the_file() {
        assert_eq!(show(&diff(Some("A=1\nB=2\n"), "A=9\nB=2\n", 5)), ["-A=1", "+A=9", " B=2"]);
        assert_eq!(show(&diff(Some("A=1\nB=2\n"), "A=1\nB=9\n", 5)), [" A=1", "-B=2", "+B=9"]);
    }
}
