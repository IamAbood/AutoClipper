//! Variable-length clip finding on a per-second score series. Pure functions, no I/O.

use crate::transcribe::{Segment, Word};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct Params {
    pub min_len: f64,
    pub max_len: f64,
    /// Fraction of the peak height above baseline the score must stay above.
    pub sustain: f64,
    /// Longest dip (s) below the sustain threshold that doesn't end the event.
    pub max_gap: f64,
    pub pre_roll: f64,
}

impl From<&crate::settings::Settings> for Params {
    fn from(s: &crate::settings::Settings) -> Self {
        Params { min_len: s.min_len, max_len: s.max_len, sustain: s.sustain, max_gap: s.max_gap, pre_roll: s.pre_roll }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Clip {
    pub start: f64,
    pub end: f64,
    /// Second with the highest score.
    pub peak: usize,
    pub peak_score: f64,
    /// Sustain threshold used while growing the event.
    pub threshold: f64,
    /// The detected event before pre-roll/snapping/length limits: [event_start, event_end).
    pub event_start: f64,
    pub event_end: f64,
    pub start_reason: String,
    pub end_reason: String,
}

pub fn median(x: &[f64]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    let mut v = x.to_vec();
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Find up to `count` non-overlapping clips, best peak first.
pub fn find_clips(score: &[f64], sentences: &[Segment], p: &Params, count: usize) -> Vec<Clip> {
    let n = score.len();
    let baseline = median(score);
    let words: Vec<&Word> = sentences.iter().flat_map(|s| &s.words).collect();
    let mut taken = vec![false; n];
    let mut clips = Vec::new();

    while clips.len() < count {
        let Some(peak) = (0..n).filter(|&i| !taken[i]).max_by(|&a, &b| score[a].total_cmp(&score[b])) else {
            break;
        };
        let height = score[peak] - baseline;
        if height <= 1e-9 {
            break;
        }
        let thr = baseline + p.sustain * height;

        // Free (untaken) region around the peak: clips may never overlap.
        let free_lo = (0..peak).rev().find(|&i| taken[i]).map_or(0, |i| i + 1);
        let free_hi = (peak + 1..n).find(|&i| taken[i]).unwrap_or(n);

        // Grow outward while the score stays above the threshold, tolerating dips up to max_gap.
        let (mut lo, mut i) = (peak, peak);
        let mut lo_why = "start of free range";
        while i > free_lo {
            i -= 1;
            if score[i] >= thr {
                lo = i;
            } else if (lo - i) as f64 > p.max_gap {
                lo_why = "score stayed below sustain threshold longer than the allowed gap";
                break;
            }
        }
        if i == 0 && lo_why == "start of free range" {
            lo_why = "start of video";
        }
        let (mut hi, mut i) = (peak, peak);
        let mut hi_why = "end of free range";
        while i + 1 < free_hi {
            i += 1;
            if score[i] >= thr {
                hi = i;
            } else if (i - hi) as f64 > p.max_gap {
                hi_why = "score stayed below sustain threshold longer than the allowed gap";
                break;
            }
        }
        if i + 1 == n && hi_why == "end of free range" {
            hi_why = "end of video";
        }
        let (event_start, event_end) = (lo as f64, (hi + 1) as f64);
        let (flo, fhi) = (free_lo as f64, free_hi as f64);

        let mut start_reason = format!("event begins at {event_start:.0}s ({lo_why})");
        let mut end_reason = format!("event ends at {event_end:.0}s ({hi_why})");
        let mut start = (event_start - p.pre_roll).max(flo);
        if start < event_start {
            start_reason += &format!("; {:.0}s pre-roll", event_start - start);
        }
        let (s, why) = snap_start(start, sentences, &words, flo);
        start = s;
        start_reason += &format!("; {why}");
        let (e, why) = snap_end(event_end, sentences, &words, fhi);
        let mut end = e;
        end_reason += &format!("; {why}");

        if end - start > p.max_len {
            let (a, b) = best_window(score, start, end, p.max_len);
            let (a2, why_a) = snap_inward_start(a, sentences);
            let (b2, why_b) = snap_inward_end(b, sentences);
            (start, end) = (a2, b2);
            start_reason = format!("event ({event_start:.0}s-{event_end:.0}s) longer than max {:.0}s; kept the highest-scoring window; {why_a}", p.max_len);
            end_reason = format!("max length window end; {why_b}");
        }
        if end - start < p.min_len {
            // Extend the end first (keeps the snapped start; reactions follow the moment),
            // and only pull the start earlier if the end hits the next clip / video end.
            let e2 = (start + p.min_len).min(fhi);
            let s2 = (e2 - p.min_len).max(flo);
            if s2 < start {
                start_reason += &format!("; extended {:.1}s earlier to reach min length", start - s2);
            }
            if e2 > end {
                end_reason += &format!("; extended {:.1}s later to reach min length", e2 - end);
            }
            (start, end) = (s2, e2);
        }

        for t in taken.iter_mut().take((end.ceil() as usize).min(n)).skip(start.floor() as usize) {
            *t = true;
        }
        taken[peak] = true;
        clips.push(Clip {
            start,
            end,
            peak,
            peak_score: score[peak],
            threshold: thr,
            event_start,
            event_end,
            start_reason,
            end_reason,
        });
    }
    clips
}

fn snippet(s: &Segment) -> String {
    let t: String = s.text.chars().take(40).collect();
    if s.text.chars().count() > 40 { format!("{t}…") } else { t }
}

/// Move the start back to a nearby sentence start, or to the start of a word cut in half.
fn snap_start(t: f64, sentences: &[Segment], words: &[&Word], floor: f64) -> (f64, String) {
    let best = sentences
        .iter()
        .filter(|s| s.start >= floor && s.start >= t - 5.0 && s.start <= t + 1.0)
        .min_by(|a, b| (a.start - t).abs().total_cmp(&(b.start - t).abs()));
    if let Some(s) = best {
        return (s.start, format!("snapped to sentence start \"{}\"", snippet(s)));
    }
    if let Some(w) = words.iter().find(|w| w.start < t && w.end > t && w.start >= floor) {
        return (w.start, format!("moved to start of word \"{}\"", w.text));
    }
    (t, "no speech at this point".into())
}

/// Move the end forward to a nearby sentence end, or to the end of a word cut in half.
fn snap_end(t: f64, sentences: &[Segment], words: &[&Word], ceil: f64) -> (f64, String) {
    let best = sentences
        .iter()
        .filter(|s| s.end <= ceil && s.end >= t - 1.0 && s.end <= t + 5.0)
        .min_by(|a, b| (a.end - t).abs().total_cmp(&(b.end - t).abs()));
    if let Some(s) = best {
        return (s.end.max(t - 1.0), format!("snapped to sentence end \"{}\"", snippet(s)));
    }
    if let Some(w) = words.iter().find(|w| w.start < t && w.end > t && w.end <= ceil) {
        return (w.end, format!("extended to end of word \"{}\"", w.text));
    }
    (t, "silence / no speech at this point".into())
}

fn snap_inward_start(t: f64, sentences: &[Segment]) -> (f64, String) {
    match sentences.iter().find(|s| s.start >= t && s.start <= t + 5.0) {
        Some(s) => (s.start, format!("snapped to sentence start \"{}\"", snippet(s))),
        None => (t, "no nearby sentence start".into()),
    }
}

fn snap_inward_end(t: f64, sentences: &[Segment]) -> (f64, String) {
    match sentences.iter().rev().find(|s| s.end <= t && s.end >= t - 5.0) {
        Some(s) => (s.end, format!("snapped to sentence end \"{}\"", snippet(s))),
        None => (t, "no nearby sentence end".into()),
    }
}

/// Start/end of the `len`-second window inside [a, b] with the highest total score.
fn best_window(score: &[f64], a: f64, b: f64, len: f64) -> (f64, f64) {
    let w = len.floor() as usize;
    let (lo, hi) = (a.ceil() as usize, (b.floor() as usize).min(score.len()));
    if hi < lo + w {
        return (a, a + len);
    }
    let mut sum: f64 = score[lo..lo + w].iter().sum();
    let (mut best, mut best_at) = (sum, lo);
    for s in lo + 1..=hi - w {
        sum += score[s + w - 1] - score[s - 1];
        if sum > best {
            (best, best_at) = (sum, s);
        }
    }
    (best_at as f64, best_at as f64 + len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> Params {
        Params { min_len: 10.0, max_len: 180.0, sustain: 0.4, max_gap: 4.0, pre_roll: 3.0 }
    }

    /// Flat noise-free baseline of 0 over `n` seconds with `f` applied.
    fn series(n: usize, f: impl Fn(usize) -> f64) -> Vec<f64> {
        (0..n).map(f).collect()
    }

    #[test]
    fn short_spike_stays_near_min_length() {
        let s = series(600, |t| if (300..303).contains(&t) { 5.0 } else { 0.0 });
        let c = &find_clips(&s, &[], &params(), 1)[0];
        let len = c.end - c.start;
        assert!((10.0..=12.0).contains(&len), "len {len}");
        assert!(c.start <= 297.0 && c.end >= 303.0);
    }

    #[test]
    fn long_sustained_event_grows_long() {
        let s = series(1200, |t| if (400..490).contains(&t) { 3.0 + (t % 7) as f64 * 0.1 } else { 0.0 });
        let c = &find_clips(&s, &[], &params(), 1)[0];
        assert_eq!(c.event_start, 400.0);
        assert_eq!(c.event_end, 490.0);
        assert_eq!(c.start, 397.0); // pre-roll
        assert_eq!(c.end, 490.0);
    }

    #[test]
    fn event_longer_than_max_is_trimmed_to_best_window() {
        // 400 s event; the hottest stretch is 700..760.
        let s = series(2000, |t| match t {
            700..760 => 6.0,
            500..900 => 3.0,
            _ => 0.0,
        });
        let c = &find_clips(&s, &[], &params(), 1)[0];
        assert!((c.end - c.start - 180.0).abs() < 1e-9, "len {}", c.end - c.start);
        assert!(c.start <= 700.0 && c.end >= 760.0, "{}..{}", c.start, c.end);
        assert!(c.start_reason.contains("longer than max"));
    }

    #[test]
    fn short_dip_does_not_split_event() {
        let s = series(600, |t| match t {
            200..230 => 4.0,
            230..233 => 0.0, // 3 s dip < 4 s max gap
            233..260 => 4.0,
            _ => 0.0,
        });
        let clips = find_clips(&s, &[], &params(), 2);
        assert_eq!(clips[0].event_start, 200.0);
        assert_eq!(clips[0].event_end, 260.0);
        // The second clip (if any) must not overlap the first.
        if let Some(c2) = clips.get(1) {
            assert!(c2.end <= clips[0].start || c2.start >= clips[0].end);
        }
    }

    #[test]
    fn long_dip_splits_event_and_clips_never_overlap() {
        let s = series(600, |t| match t {
            200..230 => 4.0,
            240..270 => 3.5,
            _ => 0.0,
        });
        let clips = find_clips(&s, &[], &params(), 2);
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].event_end, 230.0);
        assert!(clips[1].start >= clips[0].end);
    }

    #[test]
    fn snaps_to_sentences() {
        let w = |a: f64, b: f64, t: &str| Word { start: a, end: b, text: t.into() };
        let sents = [
            crate::transcribe::sentences(vec![w(290.0, 291.0, "Okay"), w(291.0, 292.0, "watch.")]),
            crate::transcribe::sentences(vec![w(296.0, 298.0, "No"), w(298.0, 305.5, "way!")]),
        ]
        .concat();
        let s = series(600, |t| if (300..303).contains(&t) { 5.0 } else { 0.0 });
        let c = &find_clips(&s, &sents, &params(), 1)[0];
        assert_eq!(c.start, 296.0);
        assert!(c.start_reason.contains("sentence start"));
        assert!(c.end >= 305.5);
    }
}
