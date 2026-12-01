//! Title / hashtag ideas and chapters from the transcript: plain word counting, no AI.

use crate::transcribe::Segment;
use serde::Serialize;
use std::collections::HashMap;

const STOP: &[&str] = &[
    "the", "and", "that", "this", "with", "you", "your", "for", "are", "was", "were", "but", "not", "have", "has", "had",
    "they", "them", "their", "there", "then", "than", "what", "when", "where", "which", "who", "why", "how", "just", "like",
    "know", "yeah", "okay", "really", "about", "from", "into", "out", "all", "can", "could", "would", "should", "will",
    "its", "it's", "i'm", "don't", "didn't", "that's", "he's", "she's", "we're", "you're", "they're", "gonna", "going",
    "get", "got", "one", "some", "any", "very", "too", "also", "because", "been", "being", "our", "his", "her", "him",
    "she", "here", "now", "well", "right", "so", "say", "said", "see", "let", "let's", "thing", "things", "something",
    "actually", "kind", "lot", "want", "make", "even", "much", "more", "most", "other", "only", "over", "still", "way",
    "these", "those", "little", "probably", "maybe", "need", "does", "doing", "done", "each", "every", "same", "such",
    "think", "mean", "look", "come", "came", "went", "take", "took", "back", "first", "never", "always", "many",
    "في", "من", "على", "الى", "إلى", "عن", "ان", "أن", "إن", "هذا", "هذه", "انا", "أنا", "هو", "هي", "كان", "ما", "لا",
    "يا", "مع", "بس", "اللي", "شو", "ايش", "هيك", "يعني", "انت", "أنت", "احنا", "نحن", "كل", "عشان", "لما", "كمان",
];

/// Lower-cased content words (≥ 3 letters, no stop words or numbers).
fn tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split_whitespace().filter_map(|w| {
        let w: String = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_lowercase();
        (w.chars().count() >= 3 && !STOP.contains(&w.as_str()) && !w.chars().all(|c| c.is_numeric())).then_some(w)
    })
}

/// Most frequent content words, longer words first on ties.
fn top_words<'a>(texts: impl Iterator<Item = &'a str>, n: usize) -> Vec<String> {
    let mut count: HashMap<String, usize> = HashMap::new();
    for t in texts {
        for w in tokens(t) {
            *count.entry(w).or_default() += 1;
        }
    }
    let mut v: Vec<(String, usize)> = count.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.chars().count().cmp(&a.0.chars().count())).then(a.0.cmp(&b.0)));
    v.into_iter().take(n).map(|x| x.0).collect()
}

fn capitalize(w: &str) -> String {
    let mut c = w.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Ideas {
    pub titles: Vec<String>,
    pub hashtags: Vec<String>,
}

/// Title and hashtag suggestions for a clip from its spoken text and mood label.
pub fn ideas(text: &str, mood: Option<&str>) -> Ideas {
    let top = top_words(std::iter::once(text), 3);
    let mut titles = Vec::new();
    // The catchiest line: a 4–12 word sentence with the most top words in it.
    let best = text
        .split(['.', '?', '!', '؟'])
        .map(str::trim)
        .filter(|s| (4..=12).contains(&s.split_whitespace().count()))
        .max_by_key(|s| tokens(s).filter(|w| top.contains(w)).count());
    match best {
        Some(s) => titles.push(format!("“{s}”")),
        None if !text.trim().is_empty() => {
            let words: Vec<&str> = text.split_whitespace().take(10).collect();
            titles.push(format!("“{}…”", words.join(" ")));
        }
        None => {}
    }
    titles.push(
        match mood {
            Some("funny") => "This had me crying 😂",
            Some("hype") => "This went crazy 🔥",
            Some("shocking") => "Nobody expected this 😱",
            _ => "Wait for it…",
        }
        .into(),
    );
    if let Some(w) = top.first() {
        titles.push(format!("The {} moment", capitalize(w)));
    }
    let mut hashtags: Vec<String> = top.iter().map(|w| format!("#{}", w.replace('\'', ""))).collect();
    if let Some(m) = mood {
        hashtags.push(format!("#{m}"));
    }
    hashtags.extend(["#shorts".into(), "#clips".into()]);
    Ideas { titles, hashtags }
}

fn merge(bs: &[HashMap<String, f64>]) -> HashMap<&str, f64> {
    let mut m: HashMap<&str, f64> = HashMap::new();
    for b in bs {
        for (k, v) in b {
            *m.entry(k.as_str()).or_default() += v;
        }
    }
    m
}

fn cosine(a: &HashMap<&str, f64>, b: &HashMap<&str, f64>) -> f64 {
    let dot: f64 = a.iter().map(|(k, v)| v * b.get(k).unwrap_or(&0.0)).sum();
    let norm = |m: &HashMap<&str, f64>| m.values().map(|v| v * v).sum::<f64>().sqrt();
    dot / (norm(a) * norm(b)).max(1e-9)
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Chapter {
    pub start: f64,
    pub title: String,
}

/// Chapters where the vocabulary changes (TextTiling-style): compare the words of the two
/// minutes before each minute mark with the two minutes after; the least similar marks
/// (≥ 3 min apart) become chapter starts. Empty when the video is too short (< 3 chapters).
pub fn chapters(segs: &[Segment], duration: f64) -> Vec<Chapter> {
    const BLOCK: f64 = 60.0;
    const MIN_GAP: usize = 3;
    let n = (duration / BLOCK).ceil() as usize;
    if n < MIN_GAP * 3 {
        return Vec::new();
    }
    let mut blocks: Vec<HashMap<String, f64>> = vec![HashMap::new(); n];
    for w in segs.iter().flat_map(|s| &s.words) {
        let i = ((w.start / BLOCK) as usize).min(n - 1);
        for t in tokens(&w.text) {
            *blocks[i].entry(t).or_default() += 1.0;
        }
    }
    // Similarity across each block boundary i (between block i-1 and i).
    let mut gaps: Vec<(usize, f64)> =
        (MIN_GAP..=n - MIN_GAP).map(|i| (i, cosine(&merge(&blocks[i - 2..i]), &merge(&blocks[i..(i + 2).min(n)])))).collect();
    let mean = gaps.iter().map(|g| g.1).sum::<f64>() / gaps.len() as f64;
    gaps.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut cuts: Vec<usize> = Vec::new();
    for (i, sim) in gaps {
        if sim < mean && cuts.iter().all(|c| c.abs_diff(i) >= MIN_GAP) {
            cuts.push(i);
        }
    }
    cuts.sort();
    if cuts.len() < 2 {
        return Vec::new();
    }
    let mut starts = vec![0usize];
    starts.extend(cuts);
    let ends: Vec<usize> = starts.iter().skip(1).copied().chain([n]).collect();
    starts
        .iter()
        .zip(ends)
        .enumerate()
        .map(|(k, (&a, b))| {
            // Snap to the sentence starting closest to the minute mark.
            let t = a as f64 * BLOCK;
            let start = if a == 0 { 0.0 } else { segs.iter().map(|s| s.start).min_by(|x, y| (x - t).abs().total_cmp(&(y - t).abs())).unwrap_or(t) };
            let text: Vec<&str> = segs
                .iter()
                .filter(|s| s.start >= a as f64 * BLOCK && s.start < b as f64 * BLOCK)
                .map(|s| s.text.as_str())
                .collect();
            let top = top_words(text.into_iter(), 2);
            let title = if top.is_empty() { format!("Part {}", k + 1) } else { top.iter().map(|w| capitalize(w)).collect::<Vec<_>>().join(", ") };
            Chapter { start, title }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcribe::{sentences, Word};

    #[test]
    fn ideas_from_text() {
        let i = ideas("so I was on the stream. The dragon fight was absolutely insane today! dragon dragon", Some("hype"));
        assert_eq!(i.titles[0], "“The dragon fight was absolutely insane today”");
        assert_eq!(i.titles[1], "This went crazy 🔥");
        assert_eq!(i.titles[2], "The Dragon moment");
        assert_eq!(i.hashtags[0], "#dragon");
        assert!(i.hashtags.contains(&"#hype".to_string()));
    }

    #[test]
    fn chapters_follow_topic_changes() {
        // 15 minutes: cooking, then football, then music, 5 minutes each.
        let topics = [["pasta", "sauce", "garlic"], ["football", "goal", "striker"], ["guitar", "chords", "song"]];
        let words: Vec<Word> = (0..900)
            .step_by(2)
            .map(|t| {
                let topic = &topics[t / 300];
                Word { start: t as f64, end: t as f64 + 0.5, text: format!("{}.", topic[(t / 2) % 3]) }
            })
            .collect();
        let c = chapters(&sentences(words), 900.0);
        assert_eq!(c.iter().map(|c| c.start).collect::<Vec<_>>(), vec![0.0, 300.0, 600.0]);
        assert!(c[1].title.contains("Football") || c[1].title.contains("Goal") || c[1].title.contains("Striker"), "{c:?}");
        assert!(chapters(&[], 120.0).is_empty());
    }
}

