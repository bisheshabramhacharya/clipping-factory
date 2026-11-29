//! Offline heuristic selector.
//!
//! Runs when no AI key is configured (and in tests). It is deliberately
//! conservative: it looks for sentence windows that open with a hook, develop
//! one idea, and close on a resolution cue, then scores them honestly on the
//! same 1–5 rubric so the deterministic validator applies identical rules.
//! Quotes are exact transcript substrings, so faithfulness is guaranteed.

use crate::domain::{Candidate, Scores, Sentence, Transcript};
use crate::select::overlap_ms;
use crate::validate::{normalize, MAX_MS, MIN_MS};

const HOOK_STARTS: &[&str] = &[
    "what",
    "why",
    "how",
    "here's",
    "heres",
    "the biggest",
    "the problem",
    "the thing",
    "most people",
    "nobody",
    "everyone",
    "everybody",
    "if you",
    "let me tell",
    "the truth",
    "people think",
    "you know what",
    "the mistake",
    "one thing",
    "my favorite",
    "the best",
    "the worst",
    "i learned",
    "i realized",
    "the secret",
    "stop",
    "never",
    "always",
];

const CONTRAST_CUES: &[&str] = &[
    "but ",
    "actually",
    "the truth is",
    "turns out",
    "instead",
    "wrong",
    "mistake",
    "nobody talks",
    "don't realize",
    "dont realize",
    "counterintuitive",
    "surprised",
    "the opposite",
    "not what you think",
    "myth",
    "myths",
    "mistakes",
    "lie",
];

const PAYOFF_CUES: &[&str] = &[
    "so ",
    "that's why",
    "thats why",
    "which means",
    "the lesson",
    "at the end of the day",
    "that is what",
    "and that's",
    "and thats",
    "the point is",
    "that changed",
    "ever since",
    "now i",
    "the answer",
    "it works because",
    "that's how",
    "thats how",
];

const REFERENCE_CUES: &[&str] = &[
    "as i said",
    "like i said",
    "as i mentioned",
    "like i mentioned",
    "we talked about",
    "going back to",
    "earlier i",
    "mentioned earlier",
    "said earlier",
    "as we discussed",
];

const PRONOUN_OPENERS: &[&str] = &[
    "that", "this", "it", "he", "she", "they", "which", "those", "and", "so",
    // Connectives and reactions lean on the line before them.
    "but", "or", "because", "yeah", "like", "um", "uh", "well",
];

const FILLER_WORDS: &[&str] = &["um", "uh", "like", "you know", "kind of", "sort of"];

// These are production/editorial blockers, not quality signals. A local
// selector should never turn routine show housekeeping or an ad read into a
// clip merely because the window happens to be long enough.
const HOUSEKEEPING_OR_SPONSOR_CUES: &[&str] = &[
    "welcome back to the show",
    "today we are going to talk about",
    "before we begin",
    "subscribe and leave a review",
    "we will be right back",
    "we'll be right back",
    "thanks for listening",
    "now let us get into the conversation",
    "now let's get into the conversation",
    "this episode is brought to you by",
    "brought to you by",
    "sponsored by",
    "use the code",
    "discount at checkout",
    "in the episode notes",
    "in the show notes",
    "sponsor link",
    "thanks to our sponsor",
    "support for the show",
    // Channel outros.
    "if you enjoyed this",
    "watch the full episode",
    "full episode here",
    "and subscribe",
];

/// Upper bounds of the clip-length bands each start keeps a best end in.
const END_BANDS: [u64; 3] = [40_000, 60_000, MAX_MS];

/// Silence before a question that marks the start of a new exchange. A
/// window stops growing there: the question belongs to the next clip, not
/// glued onto the tail of this one.
const NEW_QUESTION_GAP_MS: u64 = 1_000;

/// True when `next` opens a new exchange after `prev`: it is a question and
/// it follows a pause of at least [`NEW_QUESTION_GAP_MS`].
fn opens_new_question(prev: &Sentence, next: &Sentence) -> bool {
    let asks = next
        .text
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '”' | '’' | ')'))
        .ends_with('?');
    asks && next.start_ms.saturating_sub(prev.end_ms) >= NEW_QUESTION_GAP_MS
}

/// A cue list matched on word edges. Text and cues both go through
/// [`normalize`] (lowercase, punctuation to single spaces) and are padded
/// with a space on each side, so "lie" never hits "believe", "so" never hits
/// "also", and "now i" never hits "know it".
struct Cues(Vec<String>);

impl Cues {
    fn new(cues: &[&str]) -> Self {
        Cues(
            cues.iter()
                .map(|c| normalize(c))
                .filter(|c| !c.is_empty())
                .map(|c| format!(" {c} "))
                .collect(),
        )
    }

    /// Any cue appears as whole words in `padded` (from [`padded_words`]).
    fn any_in(&self, padded: &str) -> bool {
        self.0.iter().any(|c| padded.contains(c.as_str()))
    }

    /// `padded` (from [`padded_words`]) opens on a cue's whole words.
    fn any_opens(&self, padded: &str) -> bool {
        self.0.iter().any(|c| padded.starts_with(c.as_str()))
    }
}

/// Normalized text padded with one space on each side, for [`Cues`].
fn padded_words(text: &str) -> String {
    format!(" {} ", normalize(text))
}

/// Function words dropped from the focus prompt before keyword matching, plus
/// the request boilerplate users naturally type ("clips about", "the part
/// where"). Topical words survive — they are the signal.
const FOCUS_STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "to", "in", "on", "for", "with", "about", "at",
    "by", "is", "are", "was", "were", "be", "been", "it", "its", "that", "this", "these", "those",
    "they", "them", "their", "where", "when", "what", "who", "how", "why", "do", "does", "did",
    "i", "we", "you", "me", "my", "our", "your", "his", "her", "he", "she", "from", "into", "any",
    "all", "get", "find", "keep", "make", "show", "clip", "clips", "moment", "moments", "part",
    "parts", "section", "bit", "video",
];

/// Keywords extracted from the free-text focus prompt: lowercased,
/// punctuation-stripped, deduplicated, stopwords and stray short tokens
/// removed. A term needs ≥3 letters or a digit to count as topical.
fn focus_terms(focus: Option<&str>) -> Vec<String> {
    let Some(focus) = focus.map(str::trim).filter(|f| !f.is_empty()) else {
        return Vec::new();
    };
    let mut terms: Vec<String> = Vec::new();
    for word in normalize(focus).split_whitespace() {
        let keep = !FOCUS_STOPWORDS.contains(&word)
            && (word.chars().count() >= 3 || word.chars().any(|c| c.is_ascii_digit()));
        if keep && !terms.iter().any(|t| t == word) {
            terms.push(word.to_string());
        }
    }
    terms
}

/// The episode title's topical terms and its adjacent topical word pairs
/// ("utterly dominate"), from a filename like
/// "_China Will Utterly Dominate_ Without This – Elon Musk (1080p).mp4".
fn title_terms(title: Option<&str>) -> (Vec<String>, Vec<String>) {
    let Some(title) = title else {
        return (Vec::new(), Vec::new());
    };
    let stem = title.rsplit_once('.').map(|(a, _)| a).unwrap_or(title);
    let mut clean = String::new();
    let mut depth = 0usize;
    for c in stem.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => clean.push(if c == '_' { ' ' } else { c }),
            _ => {}
        }
    }
    let words: Vec<String> = normalize(&clean)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let topical = |w: &str| w.chars().count() >= 3 && !FOCUS_STOPWORDS.contains(&w);
    let pairs = words
        .windows(2)
        .filter(|p| topical(&p[0]) && topical(&p[1]))
        .map(|p| format!("{} {}", p[0], p[1]))
        .collect();
    (focus_terms(Some(&clean)), pairs)
}

/// Stem-lite match: a term hits a window word on exact match, when the
/// shorter token is a prefix of the longer ("cat"~"cats"), or when it is one
/// letter shy of a prefix ("price"~"pricing", "argue"~"arguing"). The shared
/// stem must be ≥4 chars so stray short words like "art"~"party" don't match.
fn term_hits_word(term: &str, word: &str) -> bool {
    if term == word {
        return true;
    }
    let (short, long) = if term.len() <= word.len() {
        (term, word)
    } else {
        (word, term)
    };
    (long.starts_with(short) && short.len() >= 3)
        || (short.len() >= 5 && long.starts_with(&short[..short.len() - 1]))
}

/// Small rings of words a Focus prompt surely means together — the user
/// asks for "pricing" but the guest says "cost" or "fee". Kept deliberately
/// short and tight: related words should find the same topic, not widen it.
const RELATED_TERMS: &[&[&str]] = &[
    &[
        "price",
        "pricing",
        "cost",
        "charge",
        // "fees", not "fee": variants match by prefix, and a three-letter
        // "fee" would also hit "feel", "feed" and "feet".
        "fees",
        "expensive",
        "cheap",
    ],
    &["fail", "failure", "broke", "broken", "crash", "bug"],
    &["buy", "bought", "purchase", "acquire"],
    &["sell", "sold", "sale"],
    &["hire", "hired", "hiring", "recruit", "job"],
    &["learn", "lesson", "mistake", "taught"],
    &["launch", "launching", "release", "ship"],
    &["risk", "risky", "danger", "dangerous", "scary"],
    &["grow", "growth", "scale", "scaling", "expand"],
    &["story", "stories", "anecdote", "example"],
];

/// The term plus its loose variants — "ies→y" and trailing-s stems, and the
/// built-in related words — so a Focus prompt keeps meaning what the user
/// meant even when the transcript picks a different surface word. Variants
/// feed `term_hits_word`, which applies its own stem rules on both sides.
fn expanded_term_variants(term: &str) -> Vec<String> {
    let mut out = vec![term.to_string()];
    if let Some(y) = term.strip_suffix("ies") {
        out.push(format!("{y}y"));
    }
    if term.ends_with('s') && !term.ends_with("ss") {
        out.push(term[..term.len() - 1].to_string());
    }
    for ring in RELATED_TERMS {
        if ring.iter().any(|r| term_hits_word(r, term)) {
            for r in *ring {
                if !out.iter().any(|o| o == *r) {
                    out.push(r.to_string());
                }
            }
        }
    }
    out
}

/// Bonus for a window that opens on a question and still reaches a payoff
/// under a minute-plus: short fragments of the same exchange can't compete.
fn complete_exchange_boost(question_open: bool, payoff: u8, dur_s: f32) -> f32 {
    if question_open && payoff >= 4 && dur_s >= 60.0 {
        4.0
    } else {
        0.0
    }
}

/// The >50 s length tax on composite score: a window pays for seconds past
/// the short-form sweet spot — but a window whose end is a verified sentence
/// close pays only 30%, since the extra seconds bought a real ending.
fn length_tax(dur_s: f32, closed: bool) -> f32 {
    0.1 * (dur_s - 50.0).max(0.0) * if closed { 0.3 } else { 1.0 }
}

/// Sign-off boilerplate: thanks, excitement, and adjournments read as
/// pleasant closes, so windows ending on them score well — but a clip of
/// the host wrapping up is not a moment an editor posts. Only the clip's
/// last words count: a "thank you" mid-clip is ordinary speech. And only
/// in the episode's tail: the same words mid-episode are a real exchange.
const SIGNOFF_CUES: &[&str] = &[
    "thank",
    "excited",
    "pleasure",
    "honor",
    "honour",
    "looking forward",
    "appreciate",
    "anything to add",
    "take care",
    "goodbye",
    "adjourn",
    "great to have",
    "great to see",
    "we'll see you",
    "see you there",
    "see you next",
    "see you soon",
    "sign off",
    "sign-off",
];

fn signoff(window_lower: &str, end_ms: u64, source_duration_ms: u64) -> bool {
    if end_ms * 10 <= source_duration_ms * 9 {
        return false;
    }
    // The last ~15 words are what a viewer hears the clip end on; sentence
    // splits can orphan the courtesy ("Thank you.") into a "you." fragment,
    // so look at the tail words, not the closing sentence.
    let tail: String = window_lower
        .split_whitespace()
        .rev()
        .take(15)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" ");
    SIGNOFF_CUES.iter().any(|c| tail.contains(c))
}

/// Propose candidates; an optional loudness profile adds a modest composite
/// boost to high-energy windows (see [`crate::energy`]). An optional focus
/// prompt ("clips about pricing") steers ranking toward windows whose
/// transcript text matches its keywords — topical windows also pass the
/// editorial-signal gate, since the user asked for the topic directly.
/// Blank or absent focus keeps generic best-candidate ranking unchanged.
/// `title` is the uploaded filename: episodes are usually named for their
/// strongest passage, so windows that say the title's words get a moderate
/// boost.
pub fn propose(
    t: &Transcript,
    source_duration_ms: u64,
    candidate_count: usize,
    energy: Option<&crate::energy::EnergyProfile>,
    focus: Option<&str>,
    title: Option<&str>,
) -> Vec<Candidate> {
    let sentences = &t.sentences;
    if sentences.is_empty() {
        return Vec::new();
    }
    let focus_terms = focus_terms(focus);
    let focus_variants: Vec<Vec<String>> = focus_terms
        .iter()
        .map(|t| expanded_term_variants(t))
        .collect();
    let (title_terms, title_pairs) = title_terms(title);
    let hook_starts = Cues::new(HOOK_STARTS);
    let contrast_cues = Cues::new(CONTRAST_CUES);
    let payoff_cues = Cues::new(PAYOFF_CUES);
    let padded_sentences: Vec<String> = sentences.iter().map(|s| padded_words(&s.text)).collect();

    let mut scored: Vec<(f32, Candidate)> = Vec::new();

    for start_idx in 0..sentences.len() {
        let opener = &sentences[start_idx];
        let opener_lower = opener.text.to_lowercase();

        // Grow the window sentence by sentence; consider every end point that
        // lands in the 20–90s range and keep the best close in each length
        // band, so a start whose best long cut collides with a neighbor can
        // still place a shorter one.
        let mut best_end: [Option<(f32, usize, bool)>; END_BANDS.len()] = [None; END_BANDS.len()];
        for end_idx in start_idx..sentences.len() {
            // A new question after a pause starts the next exchange: stop
            // here, so one clip never glues two topics together.
            if end_idx > start_idx
                && opens_new_question(&sentences[end_idx - 1], &sentences[end_idx])
            {
                break;
            }
            let dur = sentences[end_idx].end_ms.saturating_sub(opener.start_ms);
            if dur < MIN_MS {
                continue;
            }
            if dur > MAX_MS {
                break;
            }
            let closer = &sentences[end_idx];
            let closer_lower = closer.text.to_lowercase();
            // A clip must end on a finished thought: when the transcript's
            // own sentence detection says this "sentence" was split by
            // length, not punctuation, and the words resume inside a normal
            // speech gap, ending here would cut mid-sentence. The validator
            // rejects that shape downstream; skipping it upstream leaves the
            // band open for a real close.
            let closed = if closer.word_end > closer.word_start && closer.word_end <= t.words.len()
            {
                crate::transcribe::ends_sentence(&t.words, closer.word_end - 1)
            } else {
                // Sentences without word indices (synthetic fixtures) fall
                // back to the literal terminal-punctuation check.
                closer
                    .text
                    .split_whitespace()
                    .last()
                    .is_some_and(crate::transcribe::terminal_word)
            };
            let continues = t
                .words
                .get(closer.word_end)
                .is_some_and(|w| w.start_ms.saturating_sub(closer.end_ms) < 700);
            // A clip must end on a finished thought: a question mark closes
            // the sentence grammatically but leaves the thought open — the
            // answer is the thought. Same for a close that cuts mid-sentence
            // while the words keep coming.
            let ends_on_question = closer_lower
                .split_whitespace()
                .last()
                .is_some_and(|w| w.ends_with('?'));
            if ends_on_question || (!closed && continues) {
                continue;
            }
            let mut end_score = 0.0f32;
            if closed {
                end_score += 1.0;
            }
            if payoff_cues.any_in(&padded_sentences[end_idx]) {
                end_score += 1.4;
            }
            // Reward a pause after the closing sentence (natural resolution).
            if let Some(next) = sentences.get(end_idx + 1) {
                if next.start_ms.saturating_sub(closer.end_ms) >= 700 {
                    end_score += 0.8;
                }
            } else {
                end_score += 0.5;
            }
            // Mild preference for the 30–70s sweet spot.
            let dur_s = dur as f32 / 1000.0;
            end_score += 1.0 - ((dur_s - 45.0).abs() / 45.0).min(1.0) * 0.6;

            let band = END_BANDS
                .iter()
                .position(|&max| dur <= max)
                .unwrap_or(END_BANDS.len() - 1);
            if best_end[band].is_none_or(|(s, _, _)| end_score > s) {
                best_end[band] = Some((end_score, end_idx, closed));
            }
        }
        for (end_score, end_idx, closed) in best_end.into_iter().flatten() {
            let closer = &sentences[end_idx];
            let window_text: String = sentences[start_idx..=end_idx]
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let window_lower = window_text.to_lowercase();
            let window = &sentences[start_idx..=end_idx];

            // --- Feature detection -> honest rubric scores -------------------
            let first_word = opener_lower.split_whitespace().next().unwrap_or("");
            // "That's" and "It's" lean on context as much as "that" and "it".
            let first_word = first_word.split(['\'', '’']).next().unwrap_or(first_word);
            // Whisper sometimes breaks on a pause or length instead of
            // punctuation; a window opening there starts mid-sentence.
            let mid_sentence_open = opener.word_start > 0
                && !crate::transcribe::ends_sentence(&t.words, opener.word_start - 1);
            let vague_open = mid_sentence_open || is_vague_opener(&opener_lower);
            let pronoun_open = PRONOUN_OPENERS.contains(&first_word) || vague_open;
            let hook =
                hook_starts.any_opens(&padded_sentences[start_idx]) || opener.text.contains('?');
            let padded_window = padded_words(&window_text);
            let contrast = contrast_cues.any_in(&padded_window);
            let payoff_cue = padded_sentences[end_idx.saturating_sub(1)..=end_idx]
                .iter()
                .any(|s| payoff_cues.any_in(s));
            let reference = REFERENCE_CUES.iter().any(|c| window_lower.contains(c));
            let has_number = window_text.chars().any(|c| c.is_ascii_digit());
            let word_count = window_text.split_whitespace().count().max(1);
            let normalized_window = normalize(&window_lower);
            let normalized_words: Vec<&str> = normalized_window.split_whitespace().collect();
            // Distinct focus terms present in the window, plus how much of the
            // window is actually on-topic: a stray topical tail inside a long
            // generic stretch shouldn't count, so the boost requires at least a
            // third of the window's sentences to hit.
            let focus_hits = focus_variants
                .iter()
                .filter(|variants| {
                    variants
                        .iter()
                        .any(|term| normalized_words.iter().any(|w| term_hits_word(term, w)))
                })
                .count();
            let focus_hit_sentences = window
                .iter()
                .filter(|s| {
                    let normalized = normalize(&s.text);
                    focus_variants.iter().any(|variants| {
                        variants.iter().any(|term| {
                            normalized
                                .split_whitespace()
                                .any(|w| term_hits_word(term, w))
                        })
                    })
                })
                .count();
            let focus_density = focus_hit_sentences as f32 / window.len() as f32;
            // Decisive but not absolute: the user asked for the topic directly, so
            // a topical window outweighs a generically stronger one, and only an
            // exceptional off-topic window can still outrank it.
            let focus_boost = if focus_hits == 0 || focus_density < 0.3 {
                0.0
            } else {
                (14.0 + 6.0 * focus_density + 2.0 * focus_hits as f32).min(24.0)
            };
            let title_hits = title_terms
                .iter()
                .filter(|term| normalized_words.iter().any(|w| term_hits_word(term, w)))
                .count();
            let title_phrase = title_pairs
                .iter()
                .any(|p| format!(" {normalized_window} ").contains(&format!(" {p} ")));
            let title_boost = if title_hits >= 2 {
                (1.5 * title_hits as f32).min(6.0)
            } else {
                0.0
            } + if title_phrase { 4.0 } else { 0.0 };
            let filler_count = count_fillers(&window_text);
            let filler_rate = filler_count as f32 / word_count as f32;
            let question_open = opener.text.contains('?')
                || ["what", "why", "how", "who", "when"].contains(&first_word);
            let repeated_claim = has_repeated_claim(window);
            let exchange = has_reaction_exchange(window);
            let absolute_claim = contains_absolute_claim(&window_lower);

            // Keep routine housekeeping, sponsor reads, and filler-heavy windows
            // out of the candidate set before ranking can reward their length.
            // The signal gate below remains deliberately narrow so a specific,
            // standalone thought with no magic phrase can still be proposed.
            if has_housekeeping_or_sponsor_cue(&window_lower)
                || is_filler_dominated(filler_count, filler_rate)
            {
                continue;
            }
            // No cue-phrase gate: plain, substantive talk is most of a good
            // podcast. Every window is ranked; the validator's bar decides.
            let substantive_open = !pronoun_open && is_substantive_opener(&opener.text);
            let cohesion = topic_cohesion(&normalized_words);
            let names = named_terms(window);

            let self_contained: u8 = match (pronoun_open, reference) {
                (false, false) => {
                    if hook {
                        5
                    } else {
                        4
                    }
                }
                (true, false) => 3,
                (_, true) => 2,
            };
            let opening_strength = opening_strength_tier(
                vague_open,
                hook,
                question_open,
                absolute_claim,
                substantive_open,
            );
            let specificity =
                specificity_tier(repeated_claim, has_number, contrast, absolute_claim, names);
            let tension = tension_tier(exchange, contrast, question_open);
            // A close on thanks or adjournment in the episode's tail is the
            // wrap-up, not a payoff — and payoff <3 is a validator rejection,
            // so the sign-off never reaches the list.
            let payoff = if signoff(&window_lower, closer.end_ms, source_duration_ms) {
                1
            } else {
                payoff_tier(repeated_claim, exchange, payoff_cue, end_score)
            };
            let clarity: u8 = if filler_rate > 0.12 {
                3
            } else if filler_rate > 0.06 {
                4
            } else {
                5
            };
            let context_dependency: u8 = if reference {
                4
            } else if pronoun_open {
                3
            } else {
                1
            };
            let slop_risk: u8 = 1; // continuous faithful excerpt, no effects

            let scores = Scores {
                self_contained,
                opening_strength,
                specificity,
                tension_or_novelty: tension,
                payoff,
                clarity,
                context_dependency,
                slop_risk,
            };

            // Don't propose what the validator will reject: a doomed window
            // would still win the overlap check against a good neighbor.
            if !crate::validate::score_reasons(&scores).is_empty()
                || crate::validate::cold_open_reason(&t.words[opener.word_start..]).is_some()
            {
                continue;
            }

            let dur_s = (closer.end_ms - opener.start_ms) as f32 / 1000.0;
            // Rubric weights come from the validator's Composite score, so the
            // selector and the validator rank by the same measure.
            let composite = crate::validate::composite_score(&scores)
                + end_score
                + focus_boost
                + title_boost
                + if repeated_claim { 4.0 } else { 0.0 }
                + if exchange { 3.0 } else { 0.0 }
                + if absolute_claim { 1.5 } else { 0.0 }
                - if vague_open { 4.0 } else { 0.0 }
                // One idea developed beats a ramble across topics.
                + 6.0 * cohesion
                + 0.5 * names.min(4) as f32
                - 25.0 * filler_rate
                // Short-form lands best under a minute: a longer cut must
                // earn its extra seconds.
                - length_tax(dur_s, closed)
                // A window that opens on a question and ends on a payoff is a
                // complete exchange; fragments of one score less.
                + complete_exchange_boost(question_open, payoff, dur_s)
                + energy
                    .map(|e| crate::energy::window_boost(e, opener.start_ms, closer.end_ms))
                    .unwrap_or(0.0);

            let headline = make_headline(best_headline_sentence(window));
            let opening_quote = quote_head(&opener.text, 12);
            let closing_quote = quote_tail(&closer.text, 12);
            let mut selection_reason = make_reason(
                hook,
                question_open,
                contrast,
                payoff_cue,
                has_number,
                repeated_claim,
                exchange,
            );
            if focus_boost > 0.0 {
                selection_reason.push_str(" It matches your focus prompt.");
            }

            scored.push((
                composite,
                Candidate {
                    start_ms: opener.start_ms,
                    end_ms: closer.end_ms,
                    headline,
                    opening_quote,
                    closing_quote,
                    selection_reason,
                    scores,
                    selector_score: Some(composite),
                },
            ));
        }
    }

    // Rank, then keep a diverse, non-overlapping set spread across the source.
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut kept: Vec<Candidate> = Vec::new();
    for (_, cand) in scored {
        if kept.len() >= candidate_count {
            break;
        }
        let overlaps = kept.iter().any(|k| {
            let inter = overlap_ms(k.start_ms, k.end_ms, cand.start_ms, cand.end_ms) as f64;
            inter / ((cand.end_ms - cand.start_ms).max(1) as f64) > 0.25
        });
        if overlaps {
            continue;
        }
        // Positional diversity: don't let one hot region eat every slot.
        let third = (source_duration_ms / 3).max(1);
        let region = (cand.start_ms / third).min(2);
        let region_count = kept
            .iter()
            .filter(|k| (k.start_ms / third).min(2) == region)
            .count();
        if region_count >= (candidate_count / 2).max(2) {
            continue;
        }
        kept.push(cand);
    }
    kept
}

/// Rubric tiers: each ladder is one signal pattern rather than a blend, so a
/// window scores the highest tier it matches.
fn opening_strength_tier(
    vague_open: bool,
    hook: bool,
    question_open: bool,
    absolute_claim: bool,
    substantive_open: bool,
) -> u8 {
    if vague_open {
        3
    } else if (hook && question_open) || absolute_claim {
        5
    } else if hook || substantive_open {
        4
    } else {
        3
    }
}

fn specificity_tier(
    repeated_claim: bool,
    has_number: bool,
    contrast: bool,
    absolute_claim: bool,
    names: usize,
) -> u8 {
    if repeated_claim || (has_number && contrast) {
        5
    } else if absolute_claim || has_number || contrast || names >= 2 {
        4
    } else {
        3
    }
}

fn tension_tier(exchange: bool, contrast: bool, question_open: bool) -> u8 {
    if exchange || (contrast && question_open) {
        5
    } else if contrast || question_open {
        4
    } else {
        3
    }
}

fn payoff_tier(repeated_claim: bool, exchange: bool, payoff_cue: bool, end_score: f32) -> u8 {
    if repeated_claim || (payoff_cue && end_score >= 2.5) {
        5
    } else if exchange || payoff_cue || end_score >= 2.2 {
        4
    } else {
        3
    }
}

/// A clean statement to open on: a full sentence of 6–60 words (interview
/// questions run long), light on
/// filler, carrying at least three content words. Scores a 4 on opening
/// strength without needing a stock hook phrase.
fn is_substantive_opener(text: &str) -> bool {
    let normalized = normalize(text);
    let words: Vec<&str> = normalized.split_whitespace().collect();
    let fillers = count_fillers(text);
    let content = words.iter().filter(|w| is_content_word(w)).count();
    (6..=60).contains(&words.len()) && fillers * 10 <= words.len() && content >= 3
}

fn is_content_word(w: &str) -> bool {
    w.chars().count() >= 4 && !FOCUS_STOPWORDS.contains(&w) && !FILLER_WORDS.contains(&w)
}

/// Share of the window's content-word tokens whose stem recurs in it: a
/// window that keeps returning to its subject scores high, a ramble low.
fn topic_cohesion(words: &[&str]) -> f32 {
    let stems: Vec<String> = words
        .iter()
        .filter(|w| is_content_word(w))
        .map(|w| w.chars().take(5).collect())
        .collect();
    if stems.len() < 8 {
        return 0.0;
    }
    let repeated = stems
        .iter()
        .filter(|s| stems.iter().filter(|o| o == s).count() >= 2)
        .count();
    repeated as f32 / stems.len() as f32
}

/// Distinct capitalized words that aren't sentence-initial or "I": names,
/// places, products — concrete detail.
fn named_terms(window: &[Sentence]) -> usize {
    let mut names: Vec<String> = Vec::new();
    for s in window {
        for w in s.text.split_whitespace().skip(1) {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric());
            let capital = w.chars().next().is_some_and(char::is_uppercase);
            if capital && w != "I" && !w.starts_with("I'") && !names.iter().any(|n| n == w) {
                names.push(w.to_string());
            }
        }
    }
    names.len()
}

fn is_vague_opener(text: &str) -> bool {
    let words = text.split_whitespace().count();
    words <= 9
        && (text.contains("that")
            || text.contains("this")
            || text.contains("those")
            || text.contains(" it ")
            || text.starts_with("it "))
}

fn has_housekeeping_or_sponsor_cue(text: &str) -> bool {
    HOUSEKEEPING_OR_SPONSOR_CUES
        .iter()
        .any(|cue| text.contains(cue))
}

fn is_filler_dominated(filler_count: usize, filler_rate: f32) -> bool {
    filler_count >= 5 && filler_rate >= 0.15
}

/// Verbal filler in raw transcript text. Punctuation tells filler from
/// meaning: "like," and "you know," are filler, "I like electricity" and
/// "you know the answer" are not.
fn count_fillers(text: &str) -> usize {
    let mut count = 0;
    let mut prev = String::new();
    for token in text.split_whitespace() {
        let lower = token.to_lowercase();
        let bare: String = lower.chars().filter(|c| c.is_alphabetic()).collect();
        let comma = lower.ends_with(',');
        let filler = matches!(bare.as_str(), "um" | "uh" | "er" | "ah" | "hmm")
            || (bare == "like" && comma)
            || (bare == "know" && prev == "you" && comma)
            || (bare == "mean" && prev == "i" && comma)
            || (bare == "of" && (prev == "kind" || prev == "sort"));
        if filler {
            count += 1;
        }
        prev = bare;
    }
    count
}

fn has_repeated_claim(sentences: &[Sentence]) -> bool {
    for (i, a) in sentences.iter().enumerate() {
        let a = normalize(&a.text);
        for b in sentences.iter().skip(i + 1) {
            let b = normalize(&b.text);
            let shorter = if a.len() <= b.len() { &a } else { &b };
            let longer = if a.len() <= b.len() { &b } else { &a };
            if shorter.split_whitespace().count() >= 3 && longer.contains(shorter) {
                return true;
            }
        }
    }
    false
}

fn has_reaction_exchange(sentences: &[Sentence]) -> bool {
    sentences.windows(2).any(|pair| {
        pair[0].text.contains('?')
            && pair[1].text.split_whitespace().count() <= 12
            && pair[1].start_ms.saturating_sub(pair[0].end_ms) <= 1_500
    })
}

fn contains_absolute_claim(text: &str) -> bool {
    let lower = text.to_lowercase();
    let single_word_cue = lower.split_whitespace().any(|word| {
        matches!(
            word.trim_matches(|c: char| !c.is_alphanumeric() && c != '\''),
            "everyone" | "everybody" | "nobody" | "never" | "always"
        )
    });
    let normalized = format!(" {} ", normalize(text));
    single_word_cue || normalized.contains(" no one ") || normalized.contains(" all of us ")
}

fn repeats_elsewhere(sentence: &Sentence, sentences: &[Sentence]) -> bool {
    let claim = normalize(&sentence.text);
    claim.split_whitespace().count() >= 3
        && sentences
            .iter()
            .any(|other| !std::ptr::eq(sentence, other) && normalize(&other.text).contains(&claim))
}

/// Headline candidates come from the window's opening seconds. A sentence
/// deep in a window often sits inside a neighbouring clip too, and would give
/// two posts the same headline.
const HEADLINE_REACH_MS: u64 = 15_000;

fn best_headline_sentence(sentences: &[Sentence]) -> &Sentence {
    let reach = sentences[0].start_ms + HEADLINE_REACH_MS;
    sentences
        .iter()
        .take(5)
        .filter(|s| s.start_ms <= reach)
        .max_by_key(|s| {
            let lower = s.text.to_lowercase();
            let words = s.text.split_whitespace().count();
            let repeated = repeats_elsewhere(s, sentences) as i32;
            let absolute = contains_absolute_claim(&lower) as i32;
            let question = s.text.contains('?') as i32;
            let concise = (3..=16).contains(&words) as i32;
            repeated * 5 + absolute * 3 + question * 2 + concise
                - is_vague_opener(&lower) as i32 * 3
        })
        .unwrap_or(&sentences[0])
}

fn make_headline(opener: &Sentence) -> String {
    let mut text = opener.text.trim().to_string();
    // Strip weak leading connectives for a cleaner headline.
    const LEADS: [&str; 9] = ["so", "and", "but", "um", "uh", "well", "yeah", "okay", "ok"];
    while let Some(lead) = LEADS.iter().find(|lead| {
        let lower = text.to_lowercase();
        lower.starts_with(**lead) && lower[lead.len()..].starts_with([' ', ','])
    }) {
        text = text[lead.len()..]
            .trim_start_matches([' ', ','])
            .to_string();
    }
    let mut headline = text.trim_end_matches(['.', ',']).to_string();
    if headline.chars().count() > 90 {
        let prefix: String = headline.chars().take(90).collect();
        let cut = prefix
            .rfind(' ')
            .or_else(|| prefix.char_indices().nth(87).map(|(i, _)| i))
            .unwrap_or(prefix.len());
        headline = format!("{}…", prefix[..cut].trim_end());
    }
    // Sentence case.
    let mut chars = headline.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => headline,
    }
}

fn quote_head(text: &str, words: usize) -> String {
    text.split_whitespace()
        .take(words)
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_tail(text: &str, words: usize) -> String {
    let all: Vec<&str> = text.split_whitespace().collect();
    let start = all.len().saturating_sub(words);
    all[start..].join(" ")
}

fn make_reason(
    hook: bool,
    question: bool,
    contrast: bool,
    payoff: bool,
    number: bool,
    repeated_claim: bool,
    exchange: bool,
) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if question {
        parts.push("opens on a direct question");
    } else if hook {
        parts.push("opens by naming its subject immediately");
    } else {
        parts.push("opens on a complete thought");
    }
    if contrast {
        parts.push("sets up a tension or misconception");
    }
    if number {
        parts.push("grounds the point in specifics");
    }
    if exchange {
        parts.push("contains a quick question-and-answer turn");
    }
    if repeated_claim {
        parts.push("repeats its central claim for emphasis");
    }
    if payoff {
        parts.push("lands on a stated takeaway before it ends");
    } else {
        parts.push("resolves at a natural sentence boundary");
    }
    let mut reason = parts.join(", ");
    reason = format!(
        "The excerpt {}. Selected by local ranking across the full transcript.",
        reason
    );
    reason
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dry run of local ranking + validation on real projects:
    /// `CF_DRY_PROJECTS=dir1:dir2 cargo test --release dry_run -- --ignored --nocapture`
    /// where each dir holds a studio project's transcript.json and project.json.
    #[test]
    #[ignore]
    fn dry_run_on_real_projects() {
        let dirs = std::env::var("CF_DRY_PROJECTS").expect("set CF_DRY_PROJECTS");
        for dir in dirs.split(':') {
            let dir = std::path::Path::new(dir);
            let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
            let mut t: Transcript =
                serde_json::from_str(&read("transcript.json").unwrap()).unwrap();
            t.sentences = crate::transcribe::build_sentences(&t.words);
            let project: serde_json::Value =
                serde_json::from_str(&read("project.json").unwrap()).unwrap();
            let src = &project["source"];
            let dur = src["duration_ms"].as_u64().unwrap();
            let scenes: Vec<u64> =
                serde_json::from_value(src["scene_boundaries_ms"].clone()).unwrap_or_default();
            let energy: Option<crate::energy::EnergyProfile> =
                read("energy.json").and_then(|e| serde_json::from_str(&e).ok());
            let limit = crate::select::local_candidate_limit(dur);
            let cands = propose(
                &t,
                dur,
                limit,
                energy.as_ref(),
                None,
                src["filename"].as_str(),
            );
            let raw = cands.len();
            let report = crate::validate::validate(
                cands,
                &t,
                dur,
                "local".into(),
                &scenes,
                crate::domain::Platform::default(),
            );
            println!(
                "\n=== {} ({:.1} min): {} proposed, {} accepted",
                src["filename"].as_str().unwrap_or("?"),
                dur as f64 / 60_000.0,
                raw,
                report.accepted.len()
            );
            for a in &report.accepted {
                let c = &a.candidate;
                println!(
                    "  ACCEPT {:>5.1}-{:>5.1}s c={:.1} [{}] {}",
                    c.start_ms as f64 / 1000.0,
                    c.end_ms as f64 / 1000.0,
                    a.composite,
                    c.headline,
                    crate::validate::excerpt_text(&t, c.start_ms, c.end_ms)
                        .chars()
                        .take(300)
                        .collect::<String>()
                );
            }
            for r in &report.rejected {
                let c = &r.candidate;
                println!(
                    "  reject {:>5.1}-{:>5.1}s {:?} {}",
                    c.start_ms as f64 / 1000.0,
                    c.end_ms as f64 / 1000.0,
                    r.reasons,
                    c.opening_quote
                );
            }
        }
    }
    use crate::domain::Word;
    use crate::transcribe::build_sentences;

    fn transcript_from(script: &[(&str, u64)]) -> Transcript {
        // (sentence text, gap_ms before it); words spaced ~360ms.
        let mut words: Vec<Word> = Vec::new();
        let mut t = 0u64;
        for (text, gap) in script {
            t += gap;
            for token in text.split_whitespace() {
                words.push(Word {
                    text: token.into(),
                    start_ms: t,
                    end_ms: t + 300,
                    p: 0.92,
                });
                t += 360;
            }
        }
        let sentences = build_sentences(&words);
        Transcript {
            language: "en".into(),
            words,
            sentences,
            avg_confidence: 0.92,
        }
    }

    #[test]
    fn rubric_tiers_keep_their_grouping() {
        // Opening: (hook && question_open) || absolute_claim — an absolute
        // claim still scores 5 without a hook, and vague openers never do.
        assert_eq!(opening_strength_tier(false, false, false, true, false), 5);
        assert_eq!(opening_strength_tier(false, true, true, false, false), 5);
        assert_eq!(opening_strength_tier(false, true, false, false, false), 4);
        assert_eq!(opening_strength_tier(false, false, false, false, true), 4);
        assert_eq!(opening_strength_tier(true, true, true, true, true), 3);

        // Specificity: repeated_claim || (has_number && contrast).
        assert_eq!(specificity_tier(true, false, false, false, 0), 5);
        assert_eq!(specificity_tier(false, true, true, false, 0), 5);
        assert_eq!(specificity_tier(false, true, false, false, 0), 4);
        assert_eq!(specificity_tier(false, false, false, true, 0), 4);
        assert_eq!(specificity_tier(false, false, false, false, 2), 4);
        assert_eq!(specificity_tier(false, false, false, false, 1), 3);

        // Tension: exchange || (contrast && question_open).
        assert_eq!(tension_tier(true, false, false), 5);
        assert_eq!(tension_tier(false, true, true), 5);
        assert_eq!(tension_tier(false, true, false), 4);
        assert_eq!(tension_tier(false, false, true), 4);
        assert_eq!(tension_tier(false, false, false), 3);

        // Payoff: repeated_claim || (payoff_cue && end_score >= 2.5).
        assert_eq!(payoff_tier(true, false, false, 0.0), 5);
        assert_eq!(payoff_tier(false, false, true, 2.5), 5);
        assert_eq!(payoff_tier(false, false, true, 2.4), 4);
        assert_eq!(payoff_tier(false, true, false, 0.0), 4);
        assert_eq!(payoff_tier(false, false, false, 2.2), 4);
        assert_eq!(payoff_tier(false, false, false, 2.1), 3);
    }

    #[test]
    fn no_candidate_ends_mid_thought() {
        // A long unpunctuated stretch forces the sentence builder to split
        // mid-thought; a clip may still not close on that forced boundary.
        // Asking for many candidates surfaces every band's best end — the
        // forced split at ~26s is the only end under 40s, so pre-fix it is
        // emitted as a window's best close.
        let ramble = "the chamber pressure kept drifting all through the overnight test and every correction we made revealed another vibration that nobody on the team had predicted so we ran the sequence again and again until the sensor traces finally looked clean and the room went completely quiet because everyone understood the redesign had worked and the program could finally move forward into the next phase where the full duration firings would decide whether the whole campaign survived or whether we went back to the drawing board once more and every single engineer in the room held their breath as the countdown rolled past each checkpoint without a single abort call coming over the loop and when the shutdown command finally arrived the data was perfect";
        let t = transcript_from(&[(ramble, 0)]);
        let cands = propose(
            &t,
            t.words.last().unwrap().end_ms + 500,
            30,
            None,
            None,
            None,
        );
        assert!(!cands.is_empty());
        for c in &cands {
            let idx = t
                .words
                .iter()
                .position(|w| w.end_ms >= c.end_ms)
                .expect("clip end beyond last word");
            assert!(
                crate::transcribe::ends_sentence(&t.words, idx) || idx + 1 == t.words.len(),
                "candidate ends mid-thought on word {:?}",
                t.words[idx].text
            );
        }
    }

    #[test]
    fn a_close_never_lands_on_a_question() {
        // The answer is the finished thought, not the question that tees it
        // up — a window may still *open* on the reporter's question, but it
        // must close on the answer that follows.
        // Two regions: a complete answer window early on, and a later stretch
        // whose only close is a question mark — without the rule that second
        // region proposes a window that ends on the unanswered question.
        let filler = "the briefing covered a lot of ground on the economy and 26 billion dollars of policy today.";
        let long_question = format!(
            "so the question from the press corps then is what exactly {}about all of this?",
            "does the administration plan to do ".repeat(8)
        );
        let long_answer = format!(
            "the press secretary answered that {}the point is prices come down for everyone.",
            "the administration has a detailed plan for it and ".repeat(7)
        );
        let t = transcript_from(&[
            (
                "What is the administration doing about rising gas prices for families everywhere?",
                0,
            ),
            (filler, 60),
            (&long_answer, 60),
            (
                "How do reporters keep pressing on the same three issues every week?",
                1200,
            ),
            (filler, 60),
            (&long_question, 60),
        ]);
        let duration = t.words.last().unwrap().end_ms + 500;
        let cands = propose(&t, duration, 3, None, None, None);
        assert!(!cands.is_empty());
        for c in &cands {
            let last = t.words.iter().rfind(|w| w.end_ms <= c.end_ms).unwrap();
            assert!(
                !last.text.ends_with('?'),
                "candidate ends on a question: {}-{} {:?}",
                c.start_ms,
                c.end_ms,
                last.text
            );
        }
    }

    #[test]
    fn a_complete_exchange_earns_its_extra_seconds() {
        // The boost needs all three: a question open, a payoff-tier close,
        // and enough duration to actually contain the answer. A short
        // question fragment, a long monologue, and a long answer that never
        // lands all stay at zero.
        assert_eq!(complete_exchange_boost(true, 4, 60.0), 4.0);
        assert_eq!(complete_exchange_boost(true, 5, 89.0), 4.0);
        assert_eq!(complete_exchange_boost(true, 4, 59.9), 0.0);
        assert_eq!(complete_exchange_boost(true, 3, 90.0), 0.0);
        assert_eq!(complete_exchange_boost(false, 5, 90.0), 0.0);
    }

    #[test]
    fn a_verified_close_pays_a_third_of_the_length_tax() {
        // An 80s window pays the full >50s tax when its end is a forced split,
        // but only 30% of it when the close is a real sentence end — the
        // seconds that reach a payoff shouldn't be priced out of the ranking.
        assert_eq!(length_tax(45.0, false), 0.0);
        assert_eq!(length_tax(45.0, true), 0.0);
        assert!((length_tax(80.0, false) - 3.0).abs() < 1e-4);
        assert!((length_tax(80.0, true) - 0.9).abs() < 1e-4);
    }

    #[test]
    fn a_close_on_signoff_only_costs_in_the_episodes_tail() {
        // "thank you" ends the wrap-up, not a postable moment — but the same
        // words mid-episode are ordinary speech and cost nothing.
        let dur = 100_000;
        assert!(signoff(
            "words then so excited to see you up there.",
            95_000,
            dur
        ));
        assert!(signoff(
            "final words this hearing is adjourned.",
            99_500,
            dur
        ));
        assert!(signoff(
            "the record stays open thank you. you.",
            99_500,
            dur
        ));
        assert!(!signoff(
            "words then so excited to see you up there.",
            80_000,
            dur
        ));
        assert!(!signoff(
            "thank you for that question and here is what the data actually shows when you look at the numbers",
            99_500,
            dur
        ));
        assert!(!signoff("and that is why the policy works.", 95_000, dur));
    }

    #[test]
    fn a_tail_wrap_up_never_reaches_the_candidate_list() {
        // The episode's last stretch is the host's sign-off: it closes on
        // thanks, which scores payoff 1 — a validator rejection — so the
        // proposed list carries the real exchange, not the goodbye.
        let meat = "The reason the mission matters is that every experiment up there teaches us something we cannot learn on the ground and the crews know it in their bones.";
        let more = "When the samples come home the labs spend months on them and the papers that follow change how the next flight is designed from the start.";
        let outro = "Thank you all so much for joining us today it has been such an honor to have you here and we are so excited to have shared this time with you and to see all the work that continues after this and we hope you enjoyed listening as much as we enjoyed making it goodbye.";
        let t = transcript_from(&[(meat, 0), (more, 400), (outro, 240_000)]);
        let duration = t.words.last().unwrap().end_ms + 500;
        let cands = propose(&t, duration, 5, None, None, None);
        assert!(
            cands
                .iter()
                .all(|c| !c.closing_quote.to_lowercase().contains("goodbye")),
            "sign-off tail leaked into candidates: {:?}",
            cands.iter().map(|c| &c.closing_quote).collect::<Vec<_>>()
        );
    }

    #[test]
    fn finds_a_hooked_window_in_plausible_speech() {
        // ~40 words per sentence-group ≈ 14s each; three groups ≈ 43s total.
        let long = "Most people completely misunderstand what discipline actually is and I want to explain the real mechanics behind it because once you see it you cannot unsee it at all.";
        let mid = "The mistake is thinking discipline is about motivation when really it is about designing your environment so the default action is the right one every single day without fail.";
        let close = "So the lesson is simple: stop negotiating with yourself every morning and build the system once. That's why the habit finally sticks.";
        let t = transcript_from(&[(long, 0), (mid, 400), (close, 400)]);
        let cands = propose(
            &t,
            t.words.last().unwrap().end_ms + 500,
            3,
            None,
            None,
            None,
        );
        assert!(!cands.is_empty(), "expected at least one candidate");
        let c = &cands[0];
        assert!(c.end_ms - c.start_ms >= MIN_MS);
        assert!(c.end_ms - c.start_ms <= MAX_MS);
        assert!(c.scores.self_contained >= 4);
        assert!(!c.headline.is_empty() && c.headline.len() <= 92);
    }

    #[test]
    fn a_window_stops_at_a_new_question_after_a_pause() {
        // Two complete exchanges, each a question after a 1.5 s pause and a
        // ~30 s answer. Together they fit under 90 s, so without the stop
        // the ranker glues both topics into one long clip.
        let q1 = "Why do most new companies fail in their first two years?";
        let a1 = [
            "Most founders build a product before they find a real customer problem worth solving.",
            "They spend their savings on features that nobody asked for and nobody will pay for.",
            "The money runs out long before the market tells them what it actually wants to buy.",
            "The fix is to talk to fifty customers before you write a single line of code.",
            "That's why the best founders treat every early sale as a lesson about the market.",
        ];
        let q2 = "How should a founder pick the first market to enter?";
        let a2 = [
            "Pick the smallest group of buyers that has the problem badly and has money to spend.",
            "A narrow market lets a tiny team win every deal and learn from every lost one.",
            "Large markets look attractive on slides but they hide a hundred different customer needs.",
            "Win one niche completely and the next niche next to it becomes much easier to enter.",
            "That's how small teams grow into large companies without burning all their cash.",
        ];
        let mut script = vec![(q1, 0)];
        script.extend(a1.iter().map(|s| (*s, 300)));
        script.push((q2, 1_500));
        script.extend(a2.iter().map(|s| (*s, 300)));
        let t = transcript_from(&script);
        let q2_start = t
            .sentences
            .iter()
            .find(|s| s.text.starts_with("How should"))
            .unwrap()
            .start_ms;
        let duration = t.words.last().unwrap().end_ms + 500;
        assert!(duration < MAX_MS, "fixture must fit one glued window");

        let cands = propose(&t, duration, 6, None, None, None);
        assert!(!cands.is_empty(), "expected candidates");
        for c in &cands {
            assert!(
                !(c.start_ms < q2_start && c.end_ms > q2_start),
                "clip {}..{} joins two exchanges across the question at {}",
                c.start_ms,
                c.end_ms,
                q2_start
            );
        }
        // Both exchanges still get their own clip.
        assert!(cands.iter().any(|c| c.start_ms < q2_start));
        assert!(cands.iter().any(|c| c.start_ms >= q2_start));
    }

    #[test]
    fn only_a_question_after_a_pause_opens_a_new_exchange() {
        let s = |text: &str, start_ms: u64, end_ms: u64| Sentence {
            text: text.into(),
            start_ms,
            end_ms,
            word_start: 0,
            word_end: 0,
        };
        let prev = s("That was the whole plan.", 0, 2_000);
        assert!(opens_new_question(
            &prev,
            &s("What happened next?", 3_000, 4_000)
        ));
        assert!(opens_new_question(
            &prev,
            &s("And then what?\"", 3_000, 4_000)
        ));
        // A quick follow-up question inside one turn is not a new exchange.
        assert!(!opens_new_question(
            &prev,
            &s("What happened next?", 2_400, 3_400)
        ));
        // A pause alone is not a new exchange either.
        assert!(!opens_new_question(
            &prev,
            &s("Then we shipped it.", 3_000, 4_000)
        ));
    }

    #[test]
    fn cue_words_match_on_word_edges_only() {
        let contrast = Cues::new(CONTRAST_CUES);
        let payoff = Cues::new(PAYOFF_CUES);
        let hooks = Cues::new(HOOK_STARTS);
        let p = padded_words;

        // "lie" sits inside believe, earlier, supplies and client.
        for text in [
            "I believe the earlier supplies went to the client.",
            "We also lied about nothing.",
        ] {
            assert!(!contrast.any_in(&p(text)), "false contrast in {text:?}");
        }
        assert!(contrast.any_in(&p("That whole story was a lie.")));
        assert!(contrast.any_in(&p("It looked easy, but it was not.")));
        assert!(contrast.any_in(&p("Most of those were myths.")));

        // "so" inside "also", "now i" across "know it".
        for text in ["We also did the work.", "I know it took a long time."] {
            assert!(!payoff.any_in(&p(text)), "false payoff in {text:?}");
        }
        assert!(payoff.any_in(&p("So we kept going.")));
        assert!(payoff.any_in(&p("Now I run every launch that way.")));
        // Curly apostrophes match the straight-quote cue.
        assert!(payoff.any_in(&p("That’s why it worked.")));

        // "what" must not open "whatever", "how" must not open "however".
        assert!(!hooks.any_opens(&p("Whatever you do, keep going.")));
        assert!(!hooks.any_opens(&p("However, the numbers moved.")));
        assert!(hooks.any_opens(&p("What's the hardest part?")));
        assert!(hooks.any_opens(&p("Here's the thing about launches.")));
        // A cue must open the sentence, not appear later in it.
        assert!(!hooks.any_opens(&p("I asked what went wrong.")));
    }

    #[test]
    fn the_ranker_score_rides_on_every_candidate() {
        let long = "Most people completely misunderstand what discipline actually is and I want to explain the real mechanics behind it because once you see it you cannot unsee it at all.";
        let mid = "The mistake is thinking discipline is about motivation when really it is about designing your environment so the default action is the right one every single day without fail.";
        let close = "So the lesson is simple: stop negotiating with yourself every morning and build the system once. That's why the habit finally sticks.";
        let t = transcript_from(&[(long, 0), (mid, 400), (close, 400)]);
        let cands = propose(
            &t,
            t.words.last().unwrap().end_ms + 500,
            3,
            None,
            None,
            None,
        );
        assert!(!cands.is_empty());
        assert!(cands.iter().all(|c| c.selector_score.is_some()));
        // The list leaves the ranker best first by that score.
        let scores: Vec<f32> = cands.iter().filter_map(|c| c.selector_score).collect();
        assert!(scores.windows(2).all(|w| w[0] >= w[1]), "{scores:?}");
    }

    #[test]
    fn empty_transcript_yields_nothing() {
        let t = Transcript {
            language: "en".into(),
            words: vec![],
            sentences: vec![],
            avg_confidence: 0.0,
        };
        assert!(propose(&t, 60_000, 3, None, None, None).is_empty());
    }

    #[test]
    fn repeated_claim_and_reaction_surface_as_top_candidate() {
        let t = transcript_from(&[
            ("I believe the solution to making everybody happy is to give them what they want.", 0),
            ("Let's get them all rich.", 200),
            ("Let's get them all fit and healthy, and then let's get them all happy.", 200),
            ("Are those things even possible?", 200),
            ("Can everyone be rich?", 100),
            ("Everyone can be rich.", 100),
            ("Here's my thought exercise for you.", 200),
            ("Everyone can be rich.", 200),
            ("Everything I have created about making money is free because charging would ruin the point.", 200),
            ("Yes, everybody can be rich, and the reason is that knowledge and productive tools can spread.", 200),
        ]);
        let duration = t.words.last().unwrap().end_ms + 500;
        let cands = propose(&t, duration, 3, None, None, None);
        assert!(!cands.is_empty());
        let headline = cands[0].headline.to_lowercase();
        assert!(
            headline.contains("everyone") && headline.contains("rich"),
            "unexpected top candidate: {}",
            cands[0].headline
        );
    }

    #[test]
    fn short_demonstrative_question_is_not_self_contained() {
        assert!(is_vague_opener("how would that work?"));
        assert!(is_vague_opener("are those things possible?"));
        assert!(!is_vague_opener("can everyone be rich?"));
    }

    #[test]
    fn accented_headline_truncation_is_utf8_safe() {
        let text = format!("What {}", "é ".repeat(120));
        let t = Transcript {
            language: "en".into(),
            words: vec![],
            sentences: vec![Sentence {
                text,
                start_ms: 0,
                end_ms: 40_000,
                word_start: 0,
                word_end: 0,
            }],
            avg_confidence: 0.92,
        };

        let cands = propose(&t, 60_000, 1, None, None, None);
        assert_eq!(cands.len(), 1);
        assert!(cands[0].headline.ends_with('…'));
        assert!(cands[0].headline.chars().count() <= 91);
    }

    #[test]
    fn headline_comes_from_the_window_opening() {
        let sentence = |text: &str, start_ms: u64| Sentence {
            text: text.into(),
            start_ms,
            end_ms: start_ms + 4_000,
            word_start: 0,
            word_end: 0,
        };
        let window = [
            sentence("I will tell you the most surprising part of the work.", 0),
            sentence("It took a long time to see how it all fit together.", 5_000),
            sentence("Why does scaling work at all?", 30_000),
        ];
        assert!(best_headline_sentence(&window).start_ms < 30_000);
    }

    #[test]
    fn headline_drops_a_leading_connective_before_a_comma() {
        let opener = |text: &str| Sentence {
            text: text.into(),
            start_ms: 0,
            end_ms: 4_000,
            word_start: 0,
            word_end: 0,
        };
        assert_eq!(
            make_headline(&opener("So, we talked three years ago.")),
            "We talked three years ago"
        );
        assert_eq!(
            make_headline(&opener("Well, so the answer is no.")),
            "The answer is no"
        );
        assert_eq!(
            make_headline(&opener("Sometimes it works.")),
            "Sometimes it works"
        );
    }

    #[test]
    fn filler_count_reads_punctuation_to_tell_filler_from_meaning() {
        assert_eq!(count_fillers("I like electricity output as a proxy."), 0);
        assert_eq!(count_fillers("It's, like, you know, um, huge."), 3);
        assert_eq!(count_fillers("Do you know the answer?"), 0);
        assert_eq!(count_fillers("I mean, it's kind of big."), 2);
    }

    #[test]
    fn a_window_never_opens_mid_sentence() {
        // The first "sentence" broke on a pause, not punctuation, so the
        // second starts mid-thought and must not open a clip.
        let t = transcript_from(&[
            ("The biggest mistake founders make with pricing is", 0),
            (
                "charging too little for years because nobody tells them otherwise. So the lesson is to raise prices early. That's why it works.",
                1_200,
            ),
        ]);
        let duration = t.words.last().unwrap().end_ms + 500;
        let mid = t.sentences[1].start_ms;
        assert!(propose(&t, duration, 6, None, None, None)
            .iter()
            .filter(|c| c.start_ms == mid)
            .all(|c| c.scores.opening_strength < 4));
    }

    #[test]
    fn a_contracted_pronoun_opener_needs_context() {
        let t = transcript_from(&[
            (
                "That's why the biggest mistake founders make is charging too little for years.",
                0,
            ),
            (
                "Nobody tells them to raise prices, so the lesson is simple: raise them early and often.",
                400,
            ),
            ("That's how the good companies actually grow.", 400),
        ]);
        let duration = t.words.last().unwrap().end_ms + 500;
        assert!(propose(&t, duration, 6, None, None, None)
            .iter()
            .all(|c| c.start_ms != t.sentences[0].start_ms));
    }

    #[test]
    fn numbers_alone_do_not_turn_housekeeping_into_a_candidate() {
        let t = transcript_from(&[
            ("Episode 42 covers our 3 schedule changes.", 0),
            (
                "The first item starts at 9 and the second starts at 10.",
                500,
            ),
            ("We also have 2 reminders for next week's recording.", 500),
            ("That is the full schedule for episode 42.", 500),
        ]);
        let duration = t.words.last().unwrap().end_ms + 500;
        assert!(propose(&t, duration, 3, None, None, None).is_empty());
    }

    #[derive(serde::Deserialize)]
    struct EditorialFixture {
        name: String,
        expected: String,
        sentences: Vec<String>,
    }

    #[test]
    fn synthetic_editorial_fixtures_match_selector_expectations() {
        let fixtures: Vec<EditorialFixture> =
            serde_json::from_str(include_str!("../../evals/fixtures/editorial_cases.json"))
                .unwrap();

        for fixture in fixtures {
            let script: Vec<(&str, u64)> = fixture
                .sentences
                .iter()
                .enumerate()
                .map(|(idx, sentence)| (sentence.as_str(), if idx == 0 { 0 } else { 400 }))
                .collect();
            let t = transcript_from(&script);
            let duration = t.words.last().map(|w| w.end_ms + 500).unwrap_or(60_000);
            let candidates = propose(&t, duration, 3, None, None, None);
            let observed = if candidates.is_empty() {
                "reject"
            } else {
                "accept"
            };
            println!(
                "{}: {} candidate(s) -> {}",
                fixture.name,
                candidates.len(),
                observed
            );
            assert_eq!(
                observed, fixture.expected,
                "fixture {} produced the wrong selector outcome",
                fixture.name
            );
        }
    }

    #[test]
    fn loud_windows_outrank_quiet_ones_all_else_equal() {
        // Two structurally identical story groups (~60s of speech each, so the
        // merged whole-episode window exceeds the 90s cap and never forms).
        // Only loudness differs: the second group is an intense loud stretch.
        let a = "Most people completely misunderstand what discipline actually is and I want to explain the real mechanics behind it. Once you see it you cannot unsee it. The whole thing comes down to designing your environment so the default action is the right one every single day without fail. That is the entire secret of lasting change and it applies to money health and relationships equally. The reason most people struggle is that they rely on motivation instead of systems and motivation is a feeling that comes and goes while systems run on their own.";
        let b = "Most people also misunderstand how tiny systems compound and why small daily actions beat big annual plans every single time without exception. The reason is that momentum quietly builds when nobody is watching and then it shows up as results that look like overnight success but never are. The compounding curve always looks flat until it suddenly does not and that is when everyone calls you lucky. The truth is that the winners were just boring enough to keep going.";
        let t = transcript_from(&[(a, 0), (b, 400)]);
        let duration = t.words.last().unwrap().end_ms + 500;

        let quiet = propose(&t, duration, 3, None, None, None);
        assert!(!quiet.is_empty());
        assert!(
            quiet[0].start_ms < 10_000,
            "quiet ranking should favor the first group, got {}",
            quiet[0].start_ms
        );

        // Second group sits in an intense loud stretch; the rest is quiet.
        let mut db = vec![-45.0f32; 300];
        for v in db.iter_mut().skip(40).take(32) {
            *v = -12.0;
        }
        let energy = crate::energy::EnergyProfile { per_second_db: db };
        let boosted = propose(&t, duration, 3, Some(&energy), None, None);
        assert!(!boosted.is_empty());
        assert!(
            boosted[0].end_ms > 60_000 && boosted[0].start_ms < 40_000,
            "loud stretch should pull the top pick into the second group, got {}..{}",
            boosted[0].start_ms,
            boosted[0].end_ms
        );
    }

    // A hooky discipline cluster (~43s), then a plainly-worded pricing stretch
    // (~30s) that carries no editorial cues at all — topicality alone must
    // surface it when a focus prompt asks for it.
    fn focused_fixture() -> (Transcript, u64, u64, u64) {
        let d1 = "Most people completely misunderstand what discipline actually is and I want to explain the real mechanics behind it because once you see it you cannot unsee it at all.";
        let d2 = "The mistake is thinking discipline is about motivation when really it is about designing your environment so the default action is the right one every single day without fail.";
        let d3 = "So the lesson is simple: stop negotiating with yourself every morning and build the system once. That's why the habit finally sticks.";
        let p1 = "The pricing page lists three tiers and each tier adds seats for larger teams.";
        let p2 =
            "Monthly billing runs on the first business day and receipts go out automatically.";
        let p3 = "Enterprise contracts include a custom quote and a named account manager.";
        let p4 = "The pricing experiment ran for six weeks across two cohorts last year.";
        let p5 = "Seat counts update on renewal and the invoice total follows the plan.";
        let t = transcript_from(&[
            (d1, 0),
            (d2, 400),
            (d3, 400),
            (p1, 60_000),
            (p2, 400),
            (p3, 400),
            (p4, 400),
            (p5, 400),
        ]);
        let duration = t.words.last().unwrap().end_ms + 500;
        let pricing_start = t
            .sentences
            .iter()
            .find(|s| s.text.contains("pricing"))
            .unwrap()
            .start_ms;
        let pricing_end = t.sentences.last().unwrap().end_ms;
        (t, duration, pricing_start, pricing_end)
    }

    #[test]
    fn focus_prompt_pulls_matching_windows_to_the_top() {
        let (t, duration, pricing_start, pricing_end) = focused_fixture();
        let covers_pricing = |c: &Candidate| {
            overlap_ms(c.start_ms, c.end_ms, pricing_start, pricing_end) * 2
                >= pricing_end - pricing_start
        };

        // Without a focus, the stronger generic window ranks first.
        let generic = propose(&t, duration, 6, None, None, None);
        assert!(!generic.is_empty());
        assert!(
            !covers_pricing(&generic[0]),
            "generic ranking should not lead with the plain pricing stretch"
        );

        // With the focus, matching windows outrank stronger generic ones.
        let focused = propose(&t, duration, 6, None, Some("clips about pricing"), None);
        assert!(!focused.is_empty());
        assert!(
            covers_pricing(&focused[0]),
            "top candidate should cover the pricing stretch, got {}..{}",
            focused[0].start_ms,
            focused[0].end_ms
        );
        assert!(focused[0].selection_reason.contains("focus"));
    }

    #[test]
    fn blank_or_unmatched_focus_is_generic_ranking() {
        let (t, duration, _, _) = focused_fixture();
        let intervals =
            |c: Vec<Candidate>| c.iter().map(|c| (c.start_ms, c.end_ms)).collect::<Vec<_>>();
        let plain = intervals(propose(&t, duration, 6, None, None, None));
        assert_eq!(
            plain,
            intervals(propose(&t, duration, 6, None, Some("   "), None))
        );
        // A focus whose keywords appear nowhere changes nothing.
        assert_eq!(
            plain,
            intervals(propose(
                &t,
                duration,
                6,
                None,
                Some("zebra crossings"),
                None
            ))
        );
    }

    #[test]
    fn focus_terms_drop_boilerplate_and_keep_keywords() {
        assert_eq!(focus_terms(Some("clips about pricing")), ["pricing"]);
        assert_eq!(
            focus_terms(Some("the part where they argue about pricing")),
            ["argue", "pricing"]
        );
        assert!(focus_terms(Some("the clips")).is_empty());
        assert!(focus_terms(Some("   ")).is_empty());
        assert!(focus_terms(None).is_empty());
    }

    #[test]
    fn focus_terms_match_by_stem_not_substring() {
        assert!(term_hits_word("pricing", "price"));
        assert!(term_hits_word("argue", "arguing"));
        assert!(term_hits_word("argue", "argue"));
        assert!(term_hits_word("cat", "cats"));
        assert!(!term_hits_word("them", "thesis"));
        assert!(!term_hits_word("art", "party"));
    }

    #[test]
    fn expanded_variants_cover_ies_stems_and_related_words() {
        let pricing = expanded_term_variants("pricing");
        assert!(pricing.iter().any(|v| term_hits_word(v, "cost")));
        assert!(pricing.iter().any(|v| term_hits_word(v, "fee")));
        assert!(pricing.iter().any(|v| term_hits_word(v, "fees")));
        assert!(!pricing.iter().any(|v| term_hits_word(v, "feel")));
        assert!(pricing.iter().any(|v| term_hits_word(v, "expensive")));
        let companies = expanded_term_variants("companies");
        assert!(companies.iter().any(|v| term_hits_word(v, "company")));
        let failures = expanded_term_variants("failure");
        assert!(failures.iter().any(|v| term_hits_word(v, "broke")));
        // Unrelated topics stay single: "nasa" gains no built-in friends.
        assert_eq!(expanded_term_variants("nasa"), vec!["nasa"]);
    }

    #[test]
    fn focus_finds_a_window_that_uses_a_related_word() {
        let (t, duration, pricing_start, pricing_end) = focused_fixture();
        let covers_pricing = |c: &Candidate| {
            overlap_ms(c.start_ms, c.end_ms, pricing_start, pricing_end) * 2
                >= pricing_end - pricing_start
        };
        // The fixture's topical stretch literally says "pricing"; a focus on
        // the synonym "cost" should still find it via the related-word ring.
        let focused = propose(&t, duration, 6, None, Some("clips about cost"), None);
        assert!(
            covers_pricing(&focused[0]),
            "a 'cost' focus should rank the pricing stretch first"
        );
    }
}
