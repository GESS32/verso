//! The page's main text: Readability (`dom_smoothie`) as plain text, plus tables and code it dropped.

use dom_query::Document;
use dom_smoothie::{Config, Readability, TextMode};

/// Less text than this after extraction means the page has no article for us.
const MIN_TEXT: usize = 200;
const MAX_TABLE_ROWS: usize = 60;
const MAX_EXTRA: usize = 6000;

pub struct Extracted {
    pub title: String,
    pub text: String,
}

/// The article, or the status that explains why there is none.
pub fn extract(html: &str, url: &str) -> Result<Extracted, &'static str> {
    let cfg = Config { text_mode: TextMode::Formatted, ..Default::default() };
    let article = Readability::new(html, Some(url), Some(cfg)).and_then(|mut r| r.parse());
    let (title, text) = match article {
        Ok(a) => (a.title.to_string(), a.text_content.to_string()),
        Err(_) => (String::new(), String::new()),
    };
    let doc = Document::from(html);
    let mut text = tidy(&text);
    let extra = missing_parts(&doc, &text);
    if !extra.is_empty() {
        text = format!("{text}\n\n{extra}");
    }
    if text.chars().count() < MIN_TEXT {
        return Err(if needs_javascript(html) { "javascript_required" } else { "empty_content" });
    }
    let title = if title.trim().is_empty() { flat(&doc.select("title").text()) } else { flat(&title) };
    Ok(Extracted { title, text })
}

/// Collapse runs of spaces and of empty lines.
fn tidy(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let mut out = String::new();
    let mut blank = 0;
    for line in lines {
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        out.push_str(&line);
        blank = 0;
    }
    out
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Tables and code blocks that the article text lacks, such as a table of versions Readability took for clutter.
fn missing_parts(doc: &Document, text: &str) -> String {
    let have = flat(text);
    let mut parts: Vec<String> = vec![];
    for table in doc.select("table").iter() {
        // A table of tables is page layout.
        if table.select("table").length() > 0 {
            continue;
        }
        let rows: Vec<Vec<String>> = table
            .select("tr")
            .iter()
            .map(|tr| tr.select("th, td").iter().map(|c| flat(&c.text())).collect::<Vec<_>>())
            .filter(|cells: &Vec<String>| cells.iter().any(|c| !c.is_empty()))
            .collect();
        if rows.len() < 2 {
            continue;
        }
        let sample: Vec<&String> = rows[1..rows.len().min(3)].iter().flatten().filter(|c| c.len() >= 3).collect();
        if !sample.is_empty() && sample.iter().all(|c| have.contains(c.as_str())) {
            continue;
        }
        let lines: Vec<String> = rows.iter().take(MAX_TABLE_ROWS).map(|r| r.join(" | ")).collect();
        parts.push(lines.join("\n"));
    }
    for pre in doc.select("pre").iter() {
        let code = pre.text().to_string();
        let first = flat(code.lines().find(|l| !l.trim().is_empty()).unwrap_or_default());
        if first.len() < 3 || have.contains(&first) {
            continue;
        }
        parts.push(format!("```\n{}\n```", code.trim_end()));
    }
    let mut out = String::new();
    for part in parts {
        if out.len() + part.len() > MAX_EXTRA {
            break;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&part);
    }
    out
}

/// A page that builds itself in the browser: scripts and a `noscript` hint, but no text.
fn needs_javascript(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("<noscript") || lower.contains("enable javascript") || lower.matches("<script").count() >= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARAGRAPH: &str = "Text of the article that is long enough to count as one: it tells a story in several \
        sentences, so that Readability keeps it as the main content of the page and drops the rest.";

    fn page(body: &str) -> String {
        format!("<html><head><title>T</title></head><body><nav><a href=/>Home</a></nav>{body}</body></html>")
    }

    #[test]
    fn a_dropped_table_comes_back_and_a_kept_one_does_not_repeat() {
        let table = "<table><tr><th>Version</th><th>Released</th></tr><tr><td>3.15.3</td><td>2026-12-08</td></tr>\
            <tr><td>3.14.9</td><td>2026-10-01</td></tr></table>";
        let html = page(&format!("<article><p>{PARAGRAPH}</p><p>{PARAGRAPH}</p></article><aside>{table}</aside>"));
        let got = extract(&html, "https://example.com/").unwrap();
        assert!(got.text.contains("3.15.3 | 2026-12-08"), "{}", got.text);
        assert_eq!(got.text.matches("3.15.3").count(), 1);
        assert_eq!(got.title, "T");
    }

    #[test]
    fn pages_without_text_say_why() {
        let js =
            page("<div id=root></div><noscript>You need to enable JavaScript</noscript><script src=a.js></script>");
        assert_eq!(extract(&js, "https://example.com/").err(), Some("javascript_required"));
        assert_eq!(extract(&page("<p>Short.</p>"), "https://example.com/").err(), Some("empty_content"));
    }
}
