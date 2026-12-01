//! Word-by-word highlighted captions as ASS (for libass burn-in) and SRT.
//!
//! Each word gets its own Dialogue event showing the whole line with that word highlighted —
//! karaoke timing without `\k` sweeps, which render wrongly for right-to-left Arabic.

use crate::paths;
use crate::settings::CaptionStyle;
use crate::transcribe::Word;
use anyhow::Result;
use std::fmt::Write;
use std::path::PathBuf;

pub const LATIN_FONT: &str = "Noto Sans";
pub const ARABIC_FONT: &str = "Noto Sans Arabic";
pub const EMOJI_FONT: &str = "Noto Emoji";

/// Emoji shown after a word when `CaptionStyle::emoji` is on. Matched on the normalized word;
/// a trailing `*` matches any word starting with it.
const EMOJI: &[(&str, &str)] = &[
    ("haha*", "😂"), ("lol", "😂"), ("lmao*", "😂"), ("هههه*", "😂"), ("funny", "😂"),
    ("insane", "🔥"), ("fire", "🔥"), ("clutch", "🔥"), ("crazy", "🤯"), ("wow", "😮"),
    ("omg", "😱"), ("scary", "😱"), ("wtf", "😳"), ("dead", "💀"), ("money", "💰"),
    ("win", "🏆"), ("won", "🏆"), ("gg", "🏆"), ("love", "💖"), ("مستحيل", "😱"), ("والله", "😳"),
];

pub fn emoji_for(word: &str) -> Option<&'static str> {
    let w = crate::signals::normalize(word);
    EMOJI.iter().find(|(k, _)| match k.strip_suffix('*') {
        Some(p) => w.starts_with(p),
        None => w == *k,
    }).map(|e| e.1)
}

/// Bundled fonts, written to <data>\fonts on first use (libass reads them via `fontsdir`).
pub fn ensure_fonts() -> Result<PathBuf> {
    let dir = paths::app_dir().join("fonts");
    std::fs::create_dir_all(&dir)?;
    for (name, bytes) in [
        ("NotoSans-Bold.ttf", &include_bytes!("../../../assets/fonts/NotoSans-Bold.ttf")[..]),
        ("NotoSansArabic-Bold.ttf", &include_bytes!("../../../assets/fonts/NotoSansArabic-Bold.ttf")[..]),
        ("NotoEmoji.ttf", &include_bytes!("../../../assets/fonts/NotoEmoji.ttf")[..]),
    ] {
        let p = dir.join(name);
        if std::fs::metadata(&p).map(|m| m.len()).ok() != Some(bytes.len() as u64) {
            std::fs::write(&p, bytes)?;
        }
    }
    Ok(dir)
}

pub fn is_arabic(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}' | '\u{FB50}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}'))
}

/// "#RRGGBB" → ASS "&H00BBGGRR".
pub fn ass_color(hex: &str) -> String {
    let h = hex.trim_start_matches('#');
    let p = |i: usize| h.get(i..i + 2).unwrap_or("FF").to_uppercase();
    format!("&H00{}{}{}", p(4), p(2), p(0))
}

fn ass_time(t: f64) -> String {
    let cs = (t.max(0.0) * 100.0).round() as u64;
    format!("{}:{:02}:{:02}.{:02}", cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '{' | '}' | '\\')).collect()
}

/// Split words (clip-relative times) into display lines.
pub fn lines(words: &[Word], per_line: usize) -> Vec<&[Word]> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 0..words.len() {
        let last = i + 1 == words.len();
        let full = i + 1 - start >= per_line.max(1);
        let sentence_end = words[i].text.ends_with(['.', '?', '!', '؟', '…']);
        let pause = !last && words[i + 1].start - words[i].end > 0.8;
        if last || full || sentence_end || pause {
            out.push(&words[start..=i]);
            start = i + 1;
        }
    }
    out
}

/// Build the ASS document. `words` are clip-relative (0 = clip start). `w`×`h` is the output size.
/// `title` (may be empty) is shown in a box near the top for the whole clip.
pub fn build_ass(words: &[Word], style: &CaptionStyle, w: u32, h: u32, title: &str) -> String {
    let k = w.min(h) as f64 / 1080.0;
    let size = (style.size as f64 * k).round();
    let outline = (5.0 * k).round().max(1.0);
    let (color, hi, line_c) = (ass_color(&style.color), ass_color(&style.highlight), ass_color(&style.outline));
    // "box": opaque box behind the line (BorderStyle 3 uses the outline colour as the box).
    let (border, pad) = if style.animation == "box" { (3, (14.0 * k).round()) } else { (1, outline) };
    let mut s = String::new();
    let _ = write!(
        s,
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {w}\nPlayResY: {h}\nWrapStyle: 0\nScaledBorderAndShadow: yes\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Default,{LATIN_FONT},{size},{color},{hi},{line_c},{line_c},-1,0,0,0,100,100,0,0,{border},{pad},0,5,{m},{m},0,1\n\
         Style: Title,{LATIN_FONT},{tsize},&H00FFFFFF,&H00FFFFFF,&H20000000,&H20000000,-1,0,0,0,100,100,0,0,3,{tpad},0,5,{m},{m},0,1\n\n\
         [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
        m = (60.0 * k).round(),
        tsize = (size * 0.85).round(),
        tpad = (16.0 * k).round(),
    );
    let font_for = |t: &str| if is_arabic(t) { ARABIC_FONT } else { LATIN_FONT };
    if !title.trim().is_empty() {
        let t = clean(title.trim());
        let _ = writeln!(s, "Dialogue: 1,{},9:59:59.00,Title,,0,0,0,,{{\\pos({},{})\\fn{}}}{t}", ass_time(0.0), w / 2, (0.12 * h as f64).round(), font_for(&t));
    }
    let (px, py) = ((w as f64 / 2.0).round(), (style.position * h as f64).round());
    // Tags for the word being spoken; plain words get the line's resting state.
    let on = match style.animation.as_str() {
        "pop" => format!("{{\\c{hi}\\fscx100\\fscy100\\t(0,90,\\fscx118\\fscy118)}}"),
        "bounce" => format!("{{\\c{hi}\\fscx135\\fscy135\\t(0,150,\\fscx100\\fscy100)}}"),
        _ => format!("{{\\c{hi}}}"),
    };
    let off = format!("{{\\c{color}\\fscx100\\fscy100}}");
    let all = lines(words, style.words_per_line);
    for (li, line) in all.iter().enumerate() {
        // Keep the line up through short gaps, until the next line starts (max +0.5 s).
        let line_end = line[line.len() - 1].end + 0.5;
        let line_end = all.get(li + 1).map_or(line_end, |n| line_end.min(n[0].start));
        for (i, cur) in line.iter().enumerate() {
            let start = if i == 0 { cur.start } else { cur.start.max(line[i - 1].end.min(cur.start)) };
            let end = line.get(i + 1).map_or(line_end, |n| n.start);
            if end <= start {
                continue;
            }
            let mut text = format!("{{\\pos({px},{py})}}");
            for (j, word) in line.iter().enumerate() {
                if j > 0 {
                    text.push(' ');
                }
                let ar = is_arabic(&word.text);
                if ar {
                    let _ = write!(text, "{{\\fn{ARABIC_FONT}}}");
                }
                let t = clean(&word.text);
                if j == i {
                    let _ = write!(text, "{on}{t}{off}");
                } else {
                    text.push_str(&t);
                }
                if ar {
                    let _ = write!(text, "{{\\fn{LATIN_FONT}}}");
                }
                if let Some(e) = style.emoji.then(|| emoji_for(&word.text)).flatten() {
                    let _ = write!(text, " {{\\fn{EMOJI_FONT}}}{e}{{\\fn{LATIN_FONT}}}");
                }
            }
            let _ = writeln!(s, "Dialogue: 0,{},{},Default,,0,0,0,,{text}", ass_time(start), ass_time(end));
        }
    }
    s
}

fn srt_time(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// SRT with one cue per caption line (clip-relative times).
pub fn build_srt(words: &[Word], per_line: usize) -> String {
    let mut s = String::new();
    for (i, line) in lines(words, per_line).iter().enumerate() {
        let text: Vec<&str> = line.iter().map(|w| w.text.as_str()).collect();
        let _ = write!(s, "{}\n{} --> {}\n{}\n\n", i + 1, srt_time(line[0].start), srt_time(line[line.len() - 1].end), text.join(" "));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(a: f64, b: f64, t: &str) -> Word {
        Word { start: a, end: b, text: t.into() }
    }

    #[test]
    fn ass_highlights_each_word_and_marks_arabic() {
        let words = [w(0.0, 0.4, "Hello"), w(0.4, 0.9, "والله"), w(0.9, 1.3, "wow.")];
        let style = CaptionStyle { animation: "none".into(), ..CaptionStyle::default() };
        let ass = build_ass(&words, &style, 1080, 1920, "");
        let ev: Vec<&str> = ass.lines().filter(|l| l.starts_with("Dialogue")).collect();
        assert_eq!(ev.len(), 3);
        assert!(ev[0].contains("0:00:00.00,0:00:00.40"));
        assert!(ev[1].contains(&format!("{{\\fn{ARABIC_FONT}}}{{\\c&H0000D4FF}}والله")));
        assert!(ass.contains("PlayResY: 1920"));
        let fancy = CaptionStyle { emoji: true, ..CaptionStyle::default() };
        let ass = build_ass(&[w(0.0, 0.5, "hahaha")], &fancy, 1080, 1920, "Big moment");
        assert!(ass.contains("\\t(0,90,") && ass.contains("😂") && ass.contains("Title,,0,0,0,,{\\pos(540,230)"), "{ass}");
        assert_eq!(ass_color("#FFD400"), "&H0000D4FF");
    }

    #[test]
    fn srt_lines() {
        let words = [w(0.0, 0.5, "one"), w(0.5, 1.0, "two."), w(3.0, 3.5, "three")];
        assert_eq!(
            build_srt(&words, 4),
            "1\n00:00:00,000 --> 00:00:01,000\none two.\n\n2\n00:00:03,000 --> 00:00:03,500\nthree\n\n"
        );
    }
}
