use crate::types::{Alignment, AnchorState, Block, Remapped};
use similar::{Algorithm, DiffOp, capture_diff_slices};

const THRESHOLD: f64 = 0.5;

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn align(old: &[Block], new: &[Block]) -> Alignment {
    let old_texts: Vec<&str> = old.iter().map(|b| b.text.as_str()).collect();
    let new_texts: Vec<&str> = new.iter().map(|b| b.text.as_str()).collect();
    let mut new_to_old = vec![None; new.len()];
    let mut removed = Vec::new();
    let (mut old_pos, mut new_pos) = (0, 0);

    // An empty final match closes the last gap just like an interior one.
    let ops = capture_diff_slices(Algorithm::Myers, &old_texts, &new_texts);
    let end = DiffOp::Equal {
        old_index: old.len(),
        new_index: new.len(),
        len: 0,
    };
    for op in ops.into_iter().chain([end]) {
        let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        else {
            continue;
        };
        let pairs = pair_region(
            &old_texts[old_pos..old_index],
            &new_texts[new_pos..new_index],
        );
        let mut next = old_pos;
        for (o, n) in pairs {
            // Pairs are in document order and never cross.
            removed.extend(next..old_pos + o);
            next = old_pos + o + 1;
            new_to_old[new_pos + n] = Some((old_pos + o, false));
        }
        removed.extend(next..old_index);
        for k in 0..len {
            new_to_old[new_index + k] = Some((old_index + k, true));
        }
        old_pos = old_index + len;
        new_pos = new_index + len;
    }
    Alignment {
        new_to_old,
        removed,
    }
}

fn pair_region(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    if old.is_empty() || new.is_empty() {
        return Vec::new();
    }
    if old.len() == 1 && new.len() == 1 {
        return vec![(0, 0)];
    }
    let old_n: Vec<String> = old.iter().map(|s| normalize(s)).collect();
    let new_n: Vec<String> = new.iter().map(|s| normalize(s)).collect();
    let sim: Vec<Vec<f64>> = old_n
        .iter()
        .map(|o| {
            new_n
                .iter()
                .map(|n| strsim::normalized_levenshtein(o, n))
                .collect()
        })
        .collect();

    let (rows, cols) = (old.len(), new.len());
    let mut dp = vec![vec![0.0f64; cols + 1]; rows + 1];
    for i in 1..=rows {
        for j in 1..=cols {
            let mut best = dp[i - 1][j].max(dp[i][j - 1]);
            if sim[i - 1][j - 1] >= THRESHOLD {
                best = best.max(dp[i - 1][j - 1] + sim[i - 1][j - 1]);
            }
            dp[i][j] = best;
        }
    }

    let mut pairs = Vec::new();
    let (mut i, mut j) = (rows, cols);
    while i > 0 && j > 0 {
        if sim[i - 1][j - 1] >= THRESHOLD && dp[i][j] == dp[i - 1][j - 1] + sim[i - 1][j - 1] {
            pairs.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else if dp[i][j] == dp[i - 1][j] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    pairs.reverse();
    pairs
}

pub fn remap(old: &[Block], new: &[Block], start: usize, end: usize) -> Remapped {
    align(old, new).remap(start, end)
}

impl Alignment {
    /// New position of the last surviving block before an old block.
    pub(crate) fn preceding(&self, old: usize) -> Option<usize> {
        self.new_to_old
            .iter()
            .rposition(|m| matches!(m, Some((o, _)) if *o < old))
    }

    pub(crate) fn remap(&self, start: usize, end: usize) -> Remapped {
        let find = |old| {
            self.new_to_old
                .iter()
                .position(|m| matches!(m, Some((o, _)) if *o == old))
        };
        let exact = |n: usize| matches!(self.new_to_old[n], Some((_, true)));
        if let (Some(s), Some(e)) = (find(start), find(end))
            && s <= e
        {
            return Remapped {
                start_block: s,
                end_block: e,
                state: if exact(s) && exact(e) {
                    AnchorState::Exact
                } else {
                    AnchorState::Modified
                },
            };
        }

        let pos = self
            .preceding(start)
            .map_or(0, |n| n + 1)
            .min(self.new_to_old.len().saturating_sub(1));
        Remapped {
            start_block: pos,
            end_block: pos,
            state: AnchorState::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::split;

    const P1: &str = "The quick brown fox jumps over the lazy dog near the river bank.";
    const P2: &str = "Pack my box with five dozen liquor jugs before the storm arrives.";
    const P3: &str = "How vexingly quick daft zebras jump across the frozen meadow.";

    fn doc(paras: &[&str]) -> Vec<Block> {
        split(&paras.join("\n\n"))
    }

    #[test]
    fn identical_docs() {
        let a = doc(&[P1, P2, P3]);
        let al = align(&a, &a);
        assert_eq!(
            al.new_to_old,
            vec![Some((0, true)), Some((1, true)), Some((2, true))]
        );
        assert!(al.removed.is_empty());
    }

    #[test]
    fn insertion_at_top_shifts_indices() {
        let old = doc(&[P1, P2]);
        let new = doc(&[
            "Brand new opening paragraph, unrelated entirely: zzz 123.",
            P1,
            P2,
        ]);
        let al = align(&old, &new);
        assert_eq!(al.new_to_old, vec![None, Some((0, true)), Some((1, true))]);
        assert!(al.removed.is_empty());
        let r = remap(&old, &new, 1, 1);
        assert_eq!(
            r,
            Remapped {
                start_block: 2,
                end_block: 2,
                state: AnchorState::Exact
            }
        );
    }

    #[test]
    fn slight_edit_is_modified() {
        let old = doc(&[P1, P2, P3]);
        let new = doc(&[
            P1,
            "Pack my box with five dozen liquor jugs before the storm arrived.",
            P3,
        ]);
        let al = align(&old, &new);
        assert_eq!(al.new_to_old[1], Some((1, false)));
        assert!(al.removed.is_empty());
        assert_eq!(remap(&old, &new, 1, 1).state, AnchorState::Modified);
    }

    #[test]
    fn whitespace_only_change_is_modified() {
        let old = doc(&["alpha beta gamma delta"]);
        let new = doc(&["alpha  beta   gamma delta"]);
        assert_eq!(align(&old, &new).new_to_old, vec![Some((0, false))]);
    }

    #[test]
    fn complete_rewrite_in_place_is_modified() {
        let old = doc(&[P1, P2, P3]);
        let new = doc(&[
            P1,
            "Zzzz 0987654321 !!! @@@ ### completely different content ###",
            P3,
        ]);
        let al = align(&old, &new);
        assert_eq!(al.new_to_old[1], Some((1, false)));
        assert!(al.removed.is_empty());
        assert_eq!(remap(&old, &new, 1, 1).state, AnchorState::Modified);
    }

    #[test]
    fn complete_rewrite_split_into_two_uses_threshold() {
        let old = doc(&[P1, P2, P3]);
        let new = doc(&[
            P1,
            "Zzzz 0987654321 !!! @@@ ### completely different content ###",
            "Another unrelated sentence here 99 with nothing shared.",
            P3,
        ]);
        let al = align(&old, &new);
        assert_eq!(al.new_to_old[1], None);
        assert_eq!(al.new_to_old[2], None);
        assert_eq!(al.removed, vec![1]);
        assert_eq!(remap(&old, &new, 1, 1).state, AnchorState::Lost);
    }

    #[test]
    fn deleted_paragraph() {
        let old = doc(&[P1, P2, P3]);
        let new = doc(&[P1, P3]);
        let al = align(&old, &new);
        assert_eq!(al.new_to_old, vec![Some((0, true)), Some((2, true))]);
        assert_eq!(al.removed, vec![1]);
        let r = remap(&old, &new, 1, 1);
        assert_eq!(
            r,
            Remapped {
                start_block: 1,
                end_block: 1,
                state: AnchorState::Lost
            }
        );
    }

    #[test]
    fn swapped_paragraphs_do_not_panic() {
        let old = doc(&[P1, P2]);
        let new = doc(&[P2, P1]);
        let al = align(&old, &new);
        let matched = al.new_to_old.iter().flatten().count();
        assert!(matched >= 1);
        assert_eq!(matched + al.removed.len(), 2);
        for (a, b) in [(0, 0), (1, 1), (0, 1)] {
            let _ = remap(&old, &new, a, b);
        }
    }

    #[test]
    fn split_paragraph_best_match_is_modified() {
        let long = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau.";
        let (first, second) = long.split_at(50);
        let old = doc(&[P1, long, P3]);
        let new = doc(&[P1, first.trim_end(), second.trim_start(), P3]);
        let al = align(&old, &new);
        let matches: Vec<_> = al
            .new_to_old
            .iter()
            .flatten()
            .filter(|(o, _)| *o == 1)
            .collect();
        assert_eq!(matches.len(), 1);
        assert!(!matches[0].1);
        assert_eq!(al.new_to_old.iter().filter(|m| m.is_none()).count(), 1);
        assert_eq!(remap(&old, &new, 1, 1).state, AnchorState::Modified);
    }

    #[test]
    fn merged_paragraphs_best_match_is_modified() {
        let a = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho.";
        let b = "Sigma tau.";
        let old = doc(&[P1, a, b, P3]);
        let merged = format!("{a} {b}");
        let new = doc(&[P1, &merged, P3]);
        let al = align(&old, &new);
        assert!(matches!(al.new_to_old[1], Some((_, false))));
        assert_eq!(al.removed.len(), 1);
    }

    #[test]
    fn pairs_never_cross() {
        let old = doc(&["aaaa bbbb cccc dddd", "wwww xxxx yyyy zzzz"]);
        let new = doc(&["wwww xxxx yyyy zzzy", "aaaa bbbb cccc dddx"]);
        let al = align(&old, &new);
        let olds: Vec<usize> = al.new_to_old.iter().flatten().map(|(o, _)| *o).collect();
        assert!(olds.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn remap_exact_range_spanning_blocks() {
        let old = doc(&[P1, P2, P3]);
        let new = doc(&[
            "Intro that is brand new and totally unrelated 42.",
            P1,
            P2,
            P3,
        ]);
        let r = remap(&old, &new, 0, 2);
        assert_eq!(
            r,
            Remapped {
                start_block: 1,
                end_block: 3,
                state: AnchorState::Exact
            }
        );
    }

    #[test]
    fn remap_range_with_modified_end() {
        let old = doc(&[P1, P2, P3]);
        let new = doc(&[
            P1,
            P2,
            "How vexingly quick daft zebras jump across the frozen meadows.",
        ]);
        let r = remap(&old, &new, 0, 2);
        assert_eq!(
            r,
            Remapped {
                start_block: 0,
                end_block: 2,
                state: AnchorState::Modified
            }
        );
    }

    #[test]
    fn remap_range_end_deleted_is_lost() {
        let old = doc(&[P1, P2, P3]);
        let new = doc(&[P1, P2]);
        let r = remap(&old, &new, 0, 2);
        assert_eq!(r.state, AnchorState::Lost);
        assert_eq!(r.start_block, 0);
    }

    #[test]
    fn remap_reordered_range_is_lost() {
        let old = doc(&[P1, "mid mid mid mid mid mid mid", P2]);
        let new = doc(&[P2, "mid mid mid mid mid mid mid", P1]);
        let r = remap(&old, &new, 0, 2);
        assert_eq!(r.state, AnchorState::Lost);
    }

    #[test]
    fn remap_lost_position_after_preceding_survivor() {
        let old = doc(&[
            P1,
            P2,
            "Zzzz 0987654321 !!! @@@ ### removed content ###",
            P3,
        ]);
        let new = doc(&[P1, P2, P3]);
        let r = remap(&old, &new, 2, 2);
        assert_eq!(
            r,
            Remapped {
                start_block: 2,
                end_block: 2,
                state: AnchorState::Lost
            }
        );
    }

    #[test]
    fn remap_lost_with_no_predecessor_and_clamping() {
        let old = doc(&[P1, P2]);
        let new = doc(&[P3]);
        let r = remap(&old, &new, 0, 0);
        assert_eq!(
            r,
            Remapped {
                start_block: 0,
                end_block: 0,
                state: AnchorState::Lost
            }
        );
        let r = remap(&doc(&[P3, P1, P2]), &doc(&[P3]), 2, 2);
        assert_eq!(
            r,
            Remapped {
                start_block: 0,
                end_block: 0,
                state: AnchorState::Lost
            }
        );
    }

    #[test]
    fn remap_empty_new_doc() {
        let old = doc(&[P1, P2]);
        let r = remap(&old, &[], 1, 1);
        assert_eq!(
            r,
            Remapped {
                start_block: 0,
                end_block: 0,
                state: AnchorState::Lost
            }
        );
        assert_eq!(align(&old, &[]).removed, vec![0, 1]);
        assert!(align(&[], &[]).new_to_old.is_empty());
    }
}
