//! The `seam` topic of `record`.

use super::*;

/// MOD-10 R1 M1: how many strided ends below `text.len()` [`seam_reach`] tries before it bisects.
pub(super) const SEAM_REACH_STRIDES: usize = 8;

/// MOD-10 D18: how many stepped candidates (one `hold_back` apart) one cut tries before the
/// descent ([`seam_cut`]).
pub(super) const SEAM_ATTEMPTS: usize = 4;

/// MOD-10 D18: where a size-triggered flush may cut `text`, keeping at least `hold_back` bytes
/// open. The caller acts on the answer:
///
/// - `Some(0)`: no cut above 0 is safe, so the caller **keeps the run open** and the row grows
///   past the bound rather than split a secret. Either `text` is no longer than `hold_back` (a
///   resolved secret longer than the run), or the occurrence the first candidate falls in starts
///   the run (the descent, below), or the same of the reference when `text` is refused (below);
/// - `Some(cut)`: the caller flushes `text[..cut]` and carries the rest;
/// - `None` (`hold_back == 0`, every prefix of `text` reaching `first` refused, which is a
///   complete credential before `first`, or no safe cut in reach): the caller flushes the whole
///   run at the bound, as before MOD-10 M3.
///
/// A cut `c` is safe when scrubbing `text[..c]` and `text[c..]` apart gives, concatenated,
/// exactly what scrubbing `text` whole gives, and neither half is refused. That is the leak
/// criterion itself: every complete secret and every complete credential is masked or refused
/// identically whichever row it lands in. No cut is ever later than the last char boundary at
/// least `hold_back` bytes before the end (`first`), so a secret or credential still incomplete
/// at the bound (at most `hold_back` bytes of it are in `text`) always lands whole in the tail.
///
/// **The reference ([`seam_reach`]).** "Scrubbing `text` whole" needs a clean scrub, and `text`
/// can be refused at the bound merely because a value is not complete yet: a resolved secret that
/// is itself pattern-shaped (`sk-ant-…`, `ghp_…`, as injected keys are), or a credential, with at
/// least its rule's minimum already in the run. So the reference is a prefix `text[..end]`,
/// `first <= end <= text.len()`, that scrubs clean (the longest one when the refusal is monotonic
/// in `end`; [`seam_reach`] strides and bisects rather than try every end, R1 M1), and the search
/// below runs on it, keeping `hold_back` bytes of *it* open. Any such `end` is sound: an
/// occurrence still incomplete at the bound starts at or after `first`, hence after every cut;
/// an occurrence straddling a cut `c <= end - hold_back` is at most `hold_back + 1` bytes long,
/// so it ends by `end` and the reference masks it whole, which the probe compares against. The
/// value then completes in the carried row, where it is masked (a resolved secret) or refused
/// whole as one `scrub_residue` row (a credential), never split. `end` is `text.len()` whenever
/// `text` is clean. When every prefix tried down to `first` is refused, the refusal is (for a
/// monotonic one) complete before `first` (a credential): the session fails closed whatever the
/// cut, and the run is flushed whole.
///
/// **The search, in two passes**, over the reference (called `text` below).
///
/// 1. **Stepped**: `first`, then one `hold_back` further back each time, [`SEAM_ATTEMPTS`]
///    candidates. Because an occurrence of a secret is at most `hold_back + 1` bytes long, one
///    step back clears the occurrence that made the previous candidate unsafe; the next probe
///    re-checks in case it lands inside another. One probe in the common case.
/// 2. **Descent**, only when every stepped candidate is unsafe (a secret echoed in lines so
///    short that each step lands in the next occurrence): from `first` down to
///    `first - hold_back`, one occurrence's reach, taking the first safe cut, so it is the
///    largest safe cut in reach. Each unsafe probe names the next candidate ([`seam_jump`]): where
///    the head's scrub stops agreeing with the whole one, mapped back onto `text`, when the head's
///    scrub is `text` verbatim from there on; otherwise the char boundary just below. For
///    [`MinimalScrubber`](htui_core::scrub::MinimalScrubber) and a probe inside a masked
///    occurrence, that point is the occurrence's start `s` (or a little after it, when the
///    secret opens like the `[REDACTED]` marker), and every cut between `s` and the probe is
///    inside the occurrence, so the jump skips no safe cut. `s` itself is safe when `s > 0`: the
///    mask is one left-to-right scan, `s` is a position that scan visits, and scanning
///    `text[..s]` and `text[s..]` apart masks exactly what the whole scan masks on each side.
///    The tail then opens with `[REDACTED]`, which no pattern rule matches, and the head ends
///    where the whole text's token ends (no rule's charset holds `[`), so neither half is refused
///    when the whole is clean.
///
///    **`s == 0`.** When the occurrence the first candidate falls in starts the run (a resolved
///    secret over half the bound, and a run opening with it: a message that starts with it, or a
///    carry after a seam at an occurrence start), every cut from 1 to `first` is inside it. The
///    descent reaches 0 and answers `Some(0)`: the run is kept open until the stream moves
///    `first` past that occurrence. That is bounded: an occurrence starting at 0 ends by
///    `hold_back + 1`, and once the reference's own `first` is past `hold_back` 0 is out of
///    reach and the descent finds the next occurrence's start instead. That is a run of about
///    `2 * hold_back` bytes, plus the chunk that crosses it, when the run is clean at the bound;
///    when it is refused there the reference can end up to `hold_back` bytes short of the run,
///    so about `3 * hold_back` bytes plus one chunk.
///
///    What is left for the whole flush is a run in which a pattern rule's edge effect (below)
///    rejects every boundary in reach, or a scrubber whose masking is not one left-to-right scan;
///    it is logged at `warn`.
///
/// **Why the descent, and not a run kept open past the bound.** Keeping every unsafe run open
/// until a safe cut appears would split no occurrence either, but it has no bound of its own: a
/// stream that keeps the bound unsafe keeps the row growing until it hits a ceiling, which then
/// needs its own fallback. The descent decides from the run alone, keeps the run open only when
/// no cut can exist (`Some(0)` above), and that case ends within about `2 * hold_back` bytes
/// (`3 * hold_back` when the run is refused at the bound), plus one chunk.
///
/// **Cost.** One scrub of `text` (when `text` is refused at the bound, one per end
/// [`seam_reach`] tries: at most [`SEAM_REACH_STRIDES`] + 1 plus a bisection of one stride, R1
/// M1), then two (head and tail) per probe: one probe usually, two
/// when the stepped pass fails and the jump lands on an occurrence's start (none when it lands
/// on 0), at most [`SEAM_ATTEMPTS`] + `hold_back` when a pattern edge effect makes the descent
/// step one char at a time. A run kept open pays this on every chunk until it is cut, and that
/// is at most about `hold_back` bytes of chunks. Each probe is a pure function of `text` and the
/// scrubber, so the cut, and with it replay, stays deterministic, and nothing is held beyond the
/// run itself.
///
/// A cut that *creates* a refusal in the run as it is (a tail starting with `AKIA…` after a
/// letter, so `^` becomes a token start; a head ending in a truncated `sk-` body that no longer
/// reads as prose) is unsafe too and the search moves on. The check sees only the run, though:
/// a cut inside a word right before `sk-` or `eyJ` makes that a token start of the carried row,
/// and when the bytes still to come grow it into a key shape, the carried row is refused while
/// the whole text would not be. That is a false refusal, in the fail-closed direction (the
/// session fails), and listed with the residuals below.
///
/// **Residuals.** The check sees the run as it is at the bound, not the bytes still to come, so
/// four cases stay open, none a regression on the cut at the bound it replaces:
///
/// - A complete credential before `first` refuses every reference, so the run is flushed whole
///   as one `scrub_residue` row and the session fails closed; a value still incomplete at the
///   bound in the same run is cut with it, and its rest lands, without its prefix, in the next
///   row. The session has already failed on the first credential.
/// - `openai_api_key` is confirmed over its **whole** `sk-` body (`SK_PROSE`), so it is not
///   monotonic in the body's length. A prose-shaped body (`sk-learn-preprocessing-…`) longer than
///   `hold_back` can be cut, both halves clean, and then continue with a non-prose segment: no row
///   refuses, while the two rows concatenated would. Random key bodies are not prose-shaped for
///   75 bytes, so this needs a key that reads as words for its first 70-odd characters.
/// - `jwt` only matches once its third segment arrives, and its first two segments have no upper
///   bound, so the prefix of a JWT that does not match yet is unbounded: `PATTERN_HOLD_BACK`
///   counts the rule's 38-byte minimum, not that prefix. Every real header plus payload is well
///   over `hold_back`, so a JWT cut inside its payload leaves a clean head and a clean carried
///   row (`<payload end>.<signature>`), while the two rows concatenated would match.
/// - A cut inside a word right before `sk-` or `eyJ` (above): the carried row can be refused once
///   the rest of the key arrives, where the whole text would not be. A false refusal: the session
///   fails closed.
pub(super) fn seam_cut(scrubber: &dyn Scrubber, text: &str, hold_back: usize) -> Option<usize> {
    if hold_back == 0 {
        return None;
    }
    if text.len() <= hold_back {
        return Some(0);
    }
    let first = text.floor_char_boundary(text.len() - hold_back);
    if first == 0 {
        return Some(0);
    }
    let (reach, whole) = seam_reach(scrubber, text, first)?;
    seam_search(scrubber, reach, &whole, hold_back)
}

/// MOD-10 D18: the reference a seam is checked against ([`seam_cut`]): a prefix `text[..end]`,
/// `first <= end <= text.len()`, that scrubs clean, with its scrub. `text` itself in the common
/// case (one scrub); `None` when no end tried is clean.
///
/// R1 M1: when `text` is refused, the ends tried are [`SEAM_REACH_STRIDES`] strides of
/// `(text.len() - first) / SEAM_REACH_STRIDES` bytes down to `first`, snapped to char
/// boundaries, then a bisection between the first clean stride and the refused one above it.
/// Any clean `end` in `[first, text.len()]` is a sound reference, so a refusal that is not
/// monotonic in `end` can only make the reference shorter than the longest clean prefix, never
/// unsound. For a refusal that is monotonic (an incomplete pattern-shaped value, the case this
/// exists for) the bisection lands on the longest clean prefix. One scrub per char boundary
/// instead cost up to `hold_back + 1` scrubs of the run (seconds in a debug build for a 2 KB
/// secret); this is at most `SEAM_REACH_STRIDES + 1` plus the bisection's `log2` of one stride.
pub(super) fn seam_reach<'t>(
    scrubber: &dyn Scrubber,
    text: &'t str,
    first: usize,
) -> Option<(&'t str, String)> {
    if let Some(whole) = scrubbed_text(scrubber, text) {
        return Some((text, whole));
    }
    let stride = (text.len() - first).div_ceil(SEAM_REACH_STRIDES).max(1);
    // `refused` is the lowest end found refused; `clean` the first clean end below it.
    let (mut refused, mut end) = (text.len(), text.len());
    let mut clean = None;
    while end > first {
        // `first` is a char boundary, so the floor of any end at or above it stays at or above it.
        end = text.floor_char_boundary(end.saturating_sub(stride).max(first));
        match scrubbed_text(scrubber, &text[..end]) {
            Some(whole) => {
                clean = Some((end, whole));
                break;
            }
            None => refused = end,
        }
    }
    let (mut low, mut whole) = clean?;
    loop {
        let mid = text.floor_char_boundary(low + (refused - low) / 2);
        let mid = if mid > low {
            mid
        } else {
            text.ceil_char_boundary(low + 1)
        };
        if mid >= refused {
            break;
        }
        match scrubbed_text(scrubber, &text[..mid]) {
            Some(scrub) => (low, whole) = (mid, scrub),
            None => refused = mid,
        }
    }
    Some((&text[..low], whole))
}

/// MOD-10 D18: the stepped pass and the descent of [`seam_cut`] over `text`, whose clean scrub is
/// `whole`, keeping at least `hold_back` bytes of `text` open.
pub(super) fn seam_search(
    scrubber: &dyn Scrubber,
    text: &str,
    whole: &str,
    hold_back: usize,
) -> Option<usize> {
    if text.len() <= hold_back {
        return Some(0);
    }
    let first = text.floor_char_boundary(text.len() - hold_back);
    if first == 0 {
        return Some(0);
    }
    // `Ok` when `cut` is safe; otherwise the head's scrub (`None`: refused), for the descent.
    let probe = |cut: usize| -> Result<(), Option<String>> {
        let (head, tail) = text.split_at(cut);
        match (scrubbed_text(scrubber, head), scrubbed_text(scrubber, tail)) {
            (Some(head), Some(tail))
                if whole.len() == head.len() + tail.len()
                    && whole.starts_with(&head)
                    && whole.ends_with(&tail) =>
            {
                Ok(())
            }
            (head, _) => Err(head),
        }
    };
    let mut first_head = None;
    let mut cut = first;
    for attempt in 0..SEAM_ATTEMPTS {
        if cut == 0 {
            break;
        }
        match probe(cut) {
            Ok(()) => return Some(cut),
            Err(head) if attempt == 0 => first_head = head,
            Err(_) => {}
        }
        cut = text.floor_char_boundary(cut.saturating_sub(hold_back));
    }
    // The descent: the largest safe cut within one occurrence's reach of `first`.
    let floor = first.saturating_sub(hold_back);
    let (mut cut, mut head) = (first, first_head);
    while cut > floor {
        let next = head
            .as_deref()
            .and_then(|head| seam_jump(text, whole, head, cut))
            .filter(|&next| next < cut && next >= floor)
            .unwrap_or_else(|| text.floor_char_boundary(cut - 1));
        if next < floor {
            return None;
        }
        if next == 0 {
            return Some(0);
        }
        match probe(next) {
            Ok(()) => return Some(next),
            Err(next_head) => head = next_head,
        }
        cut = next;
    }
    None
}

/// MOD-10 D18: the descent's next candidate after an unsafe probe at `cut` ([`seam_cut`]): where
/// `head`, the scrub of `text[..cut]`, stops agreeing with `whole`, mapped back onto `text`.
/// `None` unless `head` is `text` verbatim from that point to `cut`, the one case in which the
/// mapping is exact; the descent then steps one char back instead.
pub(super) fn seam_jump(text: &str, whole: &str, head: &str, cut: usize) -> Option<usize> {
    let agree = head
        .bytes()
        .zip(whole.bytes())
        .take_while(|(head, whole)| head == whole)
        .count();
    let verbatim = &head[head.floor_char_boundary(agree)..];
    let at = cut.checked_sub(verbatim.len())?;
    (text.get(at..cut) == Some(verbatim)).then_some(at)
}
