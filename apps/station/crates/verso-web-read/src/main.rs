//! verso-web-read: read up to three web pages for a chat model. Each page becomes its main text within a token
//! budget, the parts closest to the query first, or a status that says why it could not be read.
//!
//! Usage: verso-web-read [--query=TEXT] [--max-tokens=N] -- URL [URL...]
//! URLs may also come in one argument, separated by spaces or as a JSON list. The result is one Verso protocol line on stdout.
//! `--allow-private-addresses` lets it read the home network: for tests only, a tool's manifest must not pass it.

mod extract;
mod fetch;
mod select;

use std::process::ExitCode;

use serde_json::{Value, json};
use url::Url;

use fetch::Fetched;

const MAX_PAGES: usize = 3;
const DEFAULT_TOKENS: usize = 2000;
const MAX_TOKENS: usize = 4000;
/// All pages of one call together.
const TOTAL_TOKENS: usize = 5000;

#[derive(Debug)]
struct Request {
    query: String,
    tokens: usize,
    urls: Vec<String>,
    private: bool,
}

/// The addresses of one argument. Models often write a JSON list, `["https://…"]`, where the field asks for spaces.
fn addresses(arg: &str) -> Vec<String> {
    let listed = serde_json::from_str::<Vec<String>>(arg).unwrap_or_else(|_| vec![arg.to_owned()]);
    listed.iter().flat_map(|part| part.split_whitespace()).map(str::to_owned).collect()
}

fn parse(args: impl Iterator<Item = String>) -> Result<Request, String> {
    let mut request = Request { query: String::new(), tokens: DEFAULT_TOKENS, urls: vec![], private: false };
    let mut plain = false;
    for arg in args {
        if plain || !arg.starts_with("--") {
            request.urls.extend(addresses(&arg));
        } else if arg == "--" {
            plain = true;
        } else if arg == "--allow-private-addresses" {
            request.private = true;
        } else if let Some(query) = arg.strip_prefix("--query=") {
            request.query = query.to_owned();
        } else if let Some(n) = arg.strip_prefix("--max-tokens=") {
            let n: usize = n.parse().map_err(|_| format!("--max-tokens must be a number, not {n:?}"))?;
            request.tokens = n.clamp(200, MAX_TOKENS);
        } else {
            return Err(format!("unknown option {arg}"));
        }
    }
    match request.urls.len() {
        0 => Err("no address to read".into()),
        n if n > MAX_PAGES => Err(format!("at most {MAX_PAGES} addresses at once, got {n}")),
        _ => Ok(request),
    }
}

async fn read(client: &reqwest::Client, address: &str, request: &Request, budget: usize) -> Value {
    let page = |status: &str, detail: String| json!({ "url": address, "status": status, "detail": detail });
    let url = match Url::parse(address) {
        Ok(url) => url,
        Err(e) => return page("invalid_url", e.to_string()),
    };
    let (final_url, title, text) = match fetch::fetch(client, &url, request.private).await {
        Fetched::Failed { status, detail } => return page(status, detail),
        Fetched::Text { url, text } => (url, String::new(), text),
        Fetched::Html { url, html } => match extract::extract(&html, &url) {
            Ok(article) => (url, article.title, article.text),
            Err(status) => return json!({ "url": address, "final_url": url, "status": status }),
        },
    };
    let (text, truncated) = select::select(&text, &request.query, budget);
    json!({
        "url": address,
        "final_url": final_url,
        "status": "ok",
        "title": title,
        "tokens": select::tokens(&text),
        "truncated": truncated,
        "text": text,
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let request = match parse(std::env::args().skip(1)) {
        Ok(request) => request,
        Err(e) => {
            eprintln!("verso-web-read: {e}");
            return ExitCode::from(2);
        }
    };
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let client = match fetch::client(request.private) {
        Ok(client) => client,
        Err(e) => {
            eprintln!("verso-web-read: cannot make an HTTP client: {e}");
            return ExitCode::FAILURE;
        }
    };
    let budget = request.tokens.min(TOTAL_TOKENS / request.urls.len());
    let reads = request.urls.iter().map(|u| read(&client, u, &request, budget));
    let pages = futures_util::future::join_all(reads).await;
    println!("{}", json!({ "verso": "result", "value": { "pages": pages } }));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Request, String> {
        parse(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn arguments() {
        let r = args(&["--query=q w", "--max-tokens=9000", "--", "https://a.example/ https://b.example/"]).unwrap();
        assert_eq!((r.query.as_str(), r.tokens, r.urls.len()), ("q w", MAX_TOKENS, 2));
        assert_eq!(args(&["--", "--weird"]).unwrap().urls, ["--weird"]);
        assert_eq!(args(&["--", r#" ["https://a.example/", "https://b.example/"] "#]).unwrap().urls, r.urls);
        assert_eq!(args(&["--", "[https://a.example/]"]).unwrap().urls, ["[https://a.example/]"], "not JSON: as it is");
        assert!(args(&["--", "[]"]).unwrap_err().contains("no address"));
        assert!(args(&["--", r#"["a", "b", "c", "d"]"#]).unwrap_err().contains("at most 3"));
        assert!(args(&["a", "b", "c", "d"]).unwrap_err().contains("at most 3"));
        assert!(args(&[]).is_err());
        assert!(args(&["--max-tokens=many", "a"]).is_err());
    }
}
