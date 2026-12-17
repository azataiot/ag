// A word-level diff of two versions of a note, as the approvals page and
// `ag approvals show` show a proposed change: the words that stay, the
// words taken out and the words put in, in order.

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Same,
    Removed,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub part: Part,
    pub text: String,
}

/// The pieces that turn `old` into `new`, each run of one part joined.
pub fn words(old: &str, new: &str) -> Vec<Piece> {
    let diff = TextDiff::from_words(old, new);
    let mut pieces: Vec<Piece> = Vec::new();
    for change in diff.iter_all_changes() {
        let part = match change.tag() {
            ChangeTag::Equal => Part::Same,
            ChangeTag::Delete => Part::Removed,
            ChangeTag::Insert => Part::Added,
        };
        match pieces.last_mut() {
            Some(last) if last.part == part => last.text.push_str(change.value()),
            _ => pieces.push(Piece {
                part,
                text: change.value().to_string(),
            }),
        }
    }
    pieces
}

/// Whether a diff changes anything.
pub fn changes(pieces: &[Piece]) -> bool {
    pieces.iter().any(|p| p.part != Part::Same)
}

/// A diff as plain text, as `git diff --word-diff` writes it: `[-taken
/// out-]` and `{+put in+}`.
pub fn plain(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece.part {
            Part::Same => out.push_str(&piece.text),
            Part::Removed => {
                out.push_str("[-");
                out.push_str(&piece.text);
                out.push_str("-]");
            }
            Part::Added => {
                out.push_str("{+");
                out.push_str(&piece.text);
                out.push_str("+}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_keeps_the_words_that_stay_and_marks_the_rest() {
        let pieces = words("Review this diff as a senior", "Review the diff as a staff");
        assert!(changes(&pieces));
        assert_eq!(
            plain(&pieces),
            "Review [-this-]{+the+} diff as a [-senior-]{+staff+}"
        );
        assert!(!changes(&words("same text", "same text")));
        assert_eq!(plain(&words("", "new")), "{+new+}");
    }
}
