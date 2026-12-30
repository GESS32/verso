//! Fit a long text into a token budget: the beginning, then the parts closest to the query by BM25, in page order.

use std::collections::HashMap;

/// Characters per model token, measured on extracted pages: Russian text takes more tokens than English.
const CHARS_PER_TOKEN_RU: f64 = 2.75;
const CHARS_PER_TOKEN_EN: f64 = 3.7;
/// Paragraphs are merged into chunks of about this size, and longer ones are split.
const CHUNK: usize = 400;
const GAP: &str = "\n[…]\n";

pub fn chars_per_token(text: &str) -> f64 {
    let letters = text.chars().filter(|c| c.is_alphabetic()).count().max(1);
    let cyrillic = text.chars().filter(|c| ('\u{400}'..='\u{4ff}').contains(c)).count();
    if cyrillic * 3 > letters { CHARS_PER_TOKEN_RU } else { CHARS_PER_TOKEN_EN }
}

/// Estimated tokens of the text.
pub fn tokens(text: &str) -> usize {
    (text.chars().count() as f64 / chars_per_token(text)).ceil() as usize
}

/// The text within `budget` tokens, and whether something was left out.
pub fn select(text: &str, query: &str, budget: usize) -> (String, bool) {
    let limit = (budget as f64 * chars_per_token(text)) as usize;
    if text.chars().count() <= limit {
        return (text.to_owned(), false);
    }
    let chunks = chunks(text);
    let mut order: Vec<usize> = (0..chunks.len()).collect();
    let terms = words(query);
    if !terms.is_empty() {
        let scores = bm25(&chunks, &terms);
        // The beginning names the subject: it goes first, then the best matches.
        order[1..].sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
    }
    let mut taken = vec![];
    let mut used = 0;
    for i in order {
        let size = chunks[i].chars().count() + GAP.len();
        if used + size <= limit {
            taken.push(i);
            used += size;
        }
    }
    taken.sort_unstable();
    let mut out = String::new();
    for (n, &i) in taken.iter().enumerate() {
        if n > 0 {
            out.push_str(if taken[n - 1] + 1 == i { "\n\n" } else { GAP });
        }
        out.push_str(&chunks[i]);
    }
    if taken.last() != Some(&(chunks.len() - 1)) {
        out.push_str(GAP.trim_end());
    }
    (out, true)
}

fn chunks(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for paragraph in text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        for piece in split(paragraph) {
            match out.last_mut() {
                Some(last) if last.chars().count() + piece.chars().count() < CHUNK => {
                    last.push_str("\n\n");
                    last.push_str(&piece);
                }
                _ => out.push(piece),
            }
        }
    }
    out
}

/// A paragraph longer than two chunks is cut at spaces.
fn split(paragraph: &str) -> Vec<String> {
    if paragraph.chars().count() <= CHUNK * 2 {
        return vec![paragraph.to_owned()];
    }
    let mut out = vec![];
    let mut current = String::new();
    for word in paragraph.split(' ') {
        if current.chars().count() + word.chars().count() > CHUNK && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    out.extend((!current.is_empty()).then_some(current));
    out
}

/// Lowercase words cut to five letters: a rough stem that joins the forms of a Russian or English word.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .map(|w| w.to_lowercase().chars().take(5).collect())
        .collect()
}

fn bm25(chunks: &[String], terms: &[String]) -> Vec<f64> {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let docs: Vec<Vec<String>> = chunks.iter().map(|c| words(c)).collect();
    let average = docs.iter().map(Vec::len).sum::<usize>() as f64 / docs.len().max(1) as f64;
    let n = docs.len() as f64;
    docs.iter()
        .map(|doc| {
            let mut counts: HashMap<&str, f64> = HashMap::new();
            for w in doc {
                *counts.entry(w.as_str()).or_default() += 1.0;
            }
            terms
                .iter()
                .map(|t| {
                    let with = docs.iter().filter(|d| d.contains(t)).count() as f64;
                    let idf = ((n - with + 0.5) / (with + 0.5) + 1.0).ln();
                    let tf = counts.get(t.as_str()).copied().unwrap_or(0.0);
                    idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * doc.len() as f64 / average.max(1.0)))
                })
                .sum()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filler(n: usize) -> String {
        format!("Paragraph {n} talks about the weather, the trains and other things nobody asked about at all.")
    }

    #[test]
    fn a_long_text_keeps_the_beginning_and_the_part_that_answers() {
        let mut parts: Vec<String> = (0..60).map(filler).collect();
        parts[40] = "The \u{43a}\u{43b}\u{44e}\u{447}\u{435}\u{432}\u{430}\u{44f} \u{441}\u{442}\u{430}\u{432}\u{43a}\u{430} was kept at 16 percent: \u{441}\u{442}\u{430}\u{432}\u{43a}\u{438} \u{43f}\u{43e} \u{43a}\u{440}\u{435}\u{434}\u{438}\u{442}\u{430}\u{43c} \u{43d}\u{435} \u{438}\u{437}\u{43c}\u{435}\u{43d}\u{44f}\u{442}\u{441}\u{44f}.".into();
        let text = parts.join("\n\n");
        let (got, cut) = select(
            &text,
            "\u{43a}\u{43b}\u{44e}\u{447}\u{435}\u{432}\u{430}\u{44f} \u{441}\u{442}\u{430}\u{432}\u{43a}\u{430}",
            300,
        );
        assert!(cut);
        assert!(got.starts_with("Paragraph 0"), "{got}");
        assert!(got.contains("16 percent"), "{got}");
        assert!(got.contains("[…]"));
        assert!(got.chars().count() as f64 <= 300.0 * chars_per_token(&text));
        // Page order is kept.
        assert!(got.find("Paragraph 0").unwrap() < got.find("16 percent").unwrap());
    }

    #[test]
    fn a_short_text_is_whole_and_no_query_means_the_beginning() {
        assert_eq!(select("short", "q", 100), ("short".to_owned(), false));
        let text = (0..60).map(filler).collect::<Vec<_>>().join("\n\n");
        let (got, cut) = select(&text, "", 200);
        assert!(cut && got.starts_with("Paragraph 0") && !got.contains("Paragraph 59"));
    }
}
