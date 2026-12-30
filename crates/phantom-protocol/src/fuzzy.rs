use serde::{Deserialize, Serialize};

const BONUS_MATCH: i32 = 16;
const BONUS_CONSECUTIVE: i32 = 14;
const BONUS_BOUNDARY_SLASH: i32 = 22;
const BONUS_BOUNDARY_DELIM: i32 = 16;
const BONUS_BOUNDARY_CAMEL: i32 = 12;
const BONUS_FIRST_CHAR: i32 = 18;
const BONUS_BASENAME: i32 = 12;
const BONUS_EXACT_CASE: i32 = 4;
const BONUS_EXACT_MATCH: i32 = 64;
const PENALTY_GAP_START: i32 = 4;
const PENALTY_GAP_EXTENSION: i32 = 1;
const MAX_DP_CANDIDATE_LEN: usize = 512;
const MAX_DP_QUERY_LEN: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuzzyMatch {
    pub index: usize,
    pub score: i32,
}

#[derive(Default)]
pub struct FuzzyMatcher {
    query_chars: Vec<char>,
    cand_chars: Vec<char>,
    bonuses: Vec<i32>,
    prev_match: Vec<i32>,
    prev_best: Vec<i32>,
    curr_match: Vec<i32>,
    curr_best: Vec<i32>,
}

impl FuzzyMatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn score(&mut self, query: &str, candidate: &str) -> Option<i32> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut total = 0i32;
        let mut terms = 0usize;
        for term in trimmed.split_whitespace() {
            total = total.saturating_add(self.score_term(term, candidate)?);
            terms += 1;
        }
        if terms == 0 {
            return None;
        }
        if terms == 1 && trimmed.eq_ignore_ascii_case(candidate) {
            total = total.saturating_add(BONUS_EXACT_MATCH);
        }
        Some(total)
    }

    pub fn rank_paths<S: AsRef<str>>(
        &mut self,
        query: &str,
        candidates: &[S],
        limit: usize,
    ) -> Vec<FuzzyMatch> {
        if limit == 0 || query.trim().is_empty() || candidates.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::with_capacity(candidates.len().min(limit.saturating_mul(4)));
        for (index, cand) in candidates.iter().enumerate() {
            if let Some(score) = self.score(query, cand.as_ref()) {
                hits.push(FuzzyMatch { index, score });
            }
        }
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| {
                    candidates[a.index]
                        .as_ref()
                        .len()
                        .cmp(&candidates[b.index].as_ref().len())
                })
                .then_with(|| candidates[a.index].as_ref().cmp(candidates[b.index].as_ref()))
        });
        hits.truncate(limit);
        hits
    }

    fn score_term(&mut self, term: &str, candidate: &str) -> Option<i32> {
        self.query_chars.clear();
        self.query_chars.extend(term.chars());
        let q_len = self.query_chars.len();
        if q_len == 0 {
            return None;
        }

        self.cand_chars.clear();
        self.cand_chars.extend(candidate.chars());
        let c_len = self.cand_chars.len();
        if q_len > c_len {
            return None;
        }

        let case_sensitive = self.query_chars.iter().any(|c| c.is_uppercase());

        // Fast subsequence pre-check skips DP completely for non-matches.
        let mut qi = 0;
        for &cc in &self.cand_chars {
            if chars_match(self.query_chars[qi], cc, case_sensitive) {
                qi += 1;
                if qi == q_len {
                    break;
                }
            }
        }
        if qi < q_len {
            return None;
        }

        let basename_start = self
            .cand_chars
            .iter()
            .rposition(|&c| c == '/' || c == '\\')
            .map_or(0, |pos| pos + 1);

        if c_len > MAX_DP_CANDIDATE_LEN || q_len > MAX_DP_QUERY_LEN {
            return Some(self.score_greedy(case_sensitive, basename_start));
        }

        self.bonuses.clear();
        self.bonuses.reserve(c_len);
        for i in 0..c_len {
            let cur = self.cand_chars[i];
            let prev = if i > 0 {
                Some(self.cand_chars[i - 1])
            } else {
                None
            };
            let mut bonus = position_bonus(prev, cur);
            if i >= basename_start {
                bonus += BONUS_BASENAME;
            }
            self.bonuses.push(bonus);
        }

        let neg_inf = i32::MIN / 4;
        self.prev_match.clear();
        self.prev_match.resize(c_len, neg_inf);
        self.prev_best.clear();
        self.prev_best.resize(c_len, neg_inf);
        self.curr_match.clear();
        self.curr_match.resize(c_len, neg_inf);
        self.curr_best.clear();
        self.curr_best.resize(c_len, neg_inf);

        let first_q = self.query_chars[0];
        let mut running_best = neg_inf;
        for j in 0..c_len {
            let cc = self.cand_chars[j];
            if chars_match(first_q, cc, case_sensitive) {
                let case_bonus = if first_q == cc { BONUS_EXACT_CASE } else { 0 };
                let leading_penalty = if j >= basename_start {
                    ((j - basename_start) / 2) as i32
                } else {
                    (j / 2).min(8) as i32
                };
                let score = BONUS_MATCH + self.bonuses[j] + case_bonus - leading_penalty;
                self.prev_match[j] = score;
                running_best = running_best.max(score);
            }
            self.prev_best[j] = running_best;
        }

        for i in 1..q_len {
            let qc = self.query_chars[i];
            let mut best_so_far = neg_inf;
            for j in 0..c_len {
                self.curr_match[j] = neg_inf;
                if j >= i && chars_match(qc, self.cand_chars[j], case_sensitive) {
                    let case_bonus = if qc == self.cand_chars[j] {
                        BONUS_EXACT_CASE
                    } else {
                        0
                    };
                    let basename_bonus = if j >= basename_start {
                        BONUS_BASENAME
                    } else {
                        0
                    };
                    let consecutive = self.prev_match[j - 1]
                        .saturating_add(BONUS_MATCH + BONUS_CONSECUTIVE + basename_bonus + case_bonus);
                    let gapped = self.prev_best[j - 1]
                        .saturating_add(BONUS_MATCH + self.bonuses[j] + case_bonus)
                        .saturating_sub(PENALTY_GAP_START);
                    let score = consecutive.max(gapped);
                    self.curr_match[j] = score;
                    best_so_far = best_so_far.max(score);
                } else if best_so_far > neg_inf {
                    best_so_far -= PENALTY_GAP_EXTENSION;
                }
                self.curr_best[j] = best_so_far;
            }
            std::mem::swap(&mut self.prev_match, &mut self.curr_match);
            std::mem::swap(&mut self.prev_best, &mut self.curr_best);
        }

        let best = self.prev_match.iter().copied().max().unwrap_or(neg_inf);
        if best <= neg_inf / 2 {
            None
        } else {
            Some(best)
        }
    }

    fn score_greedy(&self, case_sensitive: bool, basename_start: usize) -> i32 {
        let mut score = 0i32;
        let mut qi = 0;
        let mut prev_match_idx: Option<usize> = None;

        for (j, &cc) in self.cand_chars.iter().enumerate() {
            if qi >= self.query_chars.len() {
                break;
            }
            let qc = self.query_chars[qi];
            if chars_match(qc, cc, case_sensitive) {
                let prev = if j > 0 {
                    Some(self.cand_chars[j - 1])
                } else {
                    None
                };
                score += BONUS_MATCH + position_bonus(prev, cc);
                if j >= basename_start {
                    score += BONUS_BASENAME;
                }
                if qc == cc {
                    score += BONUS_EXACT_CASE;
                }
                if let Some(p) = prev_match_idx {
                    if p + 1 == j {
                        score += BONUS_CONSECUTIVE;
                    } else {
                        let gap = (j - p - 1) as i32;
                        score -= PENALTY_GAP_START + gap * PENALTY_GAP_EXTENSION;
                    }
                }
                prev_match_idx = Some(j);
                qi += 1;
            }
        }
        score
    }
}

pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    FuzzyMatcher::new().score(query, candidate)
}

pub fn fuzzy_rank_paths<S: AsRef<str>>(
    query: &str,
    candidates: &[S],
    limit: usize,
) -> Vec<FuzzyMatch> {
    FuzzyMatcher::new().rank_paths(query, candidates, limit)
}

fn chars_match(query_char: char, cand_char: char, case_sensitive: bool) -> bool {
    if case_sensitive {
        query_char == cand_char
    } else if query_char.is_ascii() && cand_char.is_ascii() {
        query_char.eq_ignore_ascii_case(&cand_char)
    } else {
        query_char.to_lowercase().eq(cand_char.to_lowercase())
    }
}

fn position_bonus(prev: Option<char>, cur: char) -> i32 {
    match prev {
        None => BONUS_FIRST_CHAR,
        Some('/' | '\\') => BONUS_BOUNDARY_SLASH,
        Some('_' | '-' | '.' | ' ') => BONUS_BOUNDARY_DELIM,
        Some(p) if p.is_lowercase() && cur.is_uppercase() => BONUS_BOUNDARY_CAMEL,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_basename_and_consecutive_matches_above_scattered_matches() {
        let paths = [
            "src/a/p_a_t_h_s/other.rs",
            "crates/phantom-protocol/src/path.rs",
            "docs/path_notes/archive/old_path_doc.md",
        ];
        let ranked = fuzzy_rank_paths("path.rs", &paths, 10);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].index, 1);
        assert_eq!(ranked[1].index, 0);
        assert!(ranked[0].score > ranked[1].score);

        let ranked_path = fuzzy_rank_paths("path", &paths, 10);
        assert_eq!(ranked_path[0].index, 1);
    }

    #[test]
    fn smart_case_matching_works() {
        assert!(fuzzy_score("router", "GhosttySemanticEventRouter.ts").is_some());
        assert!(fuzzy_score("Router", "GhosttySemanticEventRouter.ts").is_some());
        assert!(fuzzy_score("Router", "ghosttysemanticeventrouter.ts").is_none());
    }

    #[test]
    fn multi_term_query_requires_all_terms() {
        let paths = [
            "src/features/terminal/lib/ptyWire.ts",
            "src/features/editor/lib/indent.ts",
            "crates/phantom-protocol/src/wire.rs",
        ];
        let ranked = fuzzy_rank_paths("term wire", &paths, 10);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].index, 0);
    }

    #[test]
    fn respects_limit_empty_query_and_deterministic_tie_breaking() {
        let paths = ["b/file.rs", "a/file.rs", "longer/path/file.rs"];
        assert!(fuzzy_rank_paths("", &paths, 5).is_empty());
        assert!(fuzzy_rank_paths("   ", &paths, 5).is_empty());
        assert!(fuzzy_rank_paths("file", &paths, 0).is_empty());

        let ranked = fuzzy_rank_paths("file.rs", &paths, 2);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].index, 1);
        assert_eq!(ranked[1].index, 0);
    }

    #[test]
    fn handles_long_candidates_without_panic() {
        let long = format!("{}/target.rs", "a".repeat(700));
        assert!(fuzzy_score("target.rs", &long).is_some());
        assert!(fuzzy_score("zzz", &long).is_none());
    }
}
