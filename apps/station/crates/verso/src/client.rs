//! HTTP client for `/api/v1`.

use std::path::Path;
use std::time::Duration;

use futures_util::TryStreamExt;
use reqwest::{Method, RequestBuilder, Response, StatusCode, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_util::io::ReaderStream;
use verso_api::signature::Signature;
use verso_api::{Capabilities, InstalledToolList, Problem, ToolVersion, Upload};

use crate::Failure;
use crate::config::Profile;
use crate::trust;

/// How long to wait for a response or the next chunk of data.
const IDLE: Duration = Duration::from_secs(60);
/// How long to wait for a response once the file is sent: the server is still writing it to disk.
const COMMIT: Duration = Duration::from_secs(600);
/// How long a change of the station may take: it gives its driver 15 minutes, then reads the engines anew.
const CHANGE: Duration = Duration::from_secs(16 * 60);

pub struct Client {
    http: reqwest::Client,
    /// No `read_timeout`: it counts from the start of the request and would break long uploads.
    transfer: reqwest::Client,
    idle: Duration,
    /// Addresses of the same server, such as at home and in a tailnet; the one that answers first is used.
    bases: Vec<Url>,
    /// The one in use. A bridge for an agent lives for days, and the computer leaves home meanwhile: an address that
    /// stopped answering is forgotten, and the next request chooses again.
    base: tokio::sync::Mutex<Option<Url>>,
    token: String,
    /// What the device needs for each private network the station lists; said after a request no address answered.
    hints: Vec<String>,
}

/// How long an address of a server with several may take to answer before another is chosen.
const PICK: Duration = Duration::from_secs(4);

/// Server address. Without TLS the token may be sent only to this machine.
pub fn parse_url(url: &str) -> Result<Url, String> {
    let url = Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
    let host = url.host_str().unwrap_or_default();
    let local = host == "localhost"
        || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    match url.scheme() {
        "https" => Ok(url),
        "http" if local => Ok(url),
        "http" => Err("plain http is allowed only for this machine, use https".into()),
        other => Err(format!("unsupported URL scheme: {other}")),
    }
}

impl Client {
    pub fn new(profile: &Profile, admin: bool) -> Result<Self, Failure> {
        Self::with_token(profile, profile.token(admin)?)
    }

    /// A client for one address of a profile alone, as `doctor` checks the pinned key of every address. `/health` needs
    /// no token, so a missing token file must not fail the address check.
    pub fn for_address(profile: &Profile, url: &str) -> Result<Self, Failure> {
        let one = Profile {
            url: url.to_owned(),
            more_urls: vec![],
            fingerprint: profile.fingerprint.clone(),
            token_file: profile.token_file.clone(),
            admin_token_file: profile.admin_token_file.clone(),
            networks: vec![],
        };
        Self::with_token(&one, String::new())
    }

    pub fn with_token(profile: &Profile, token: String) -> Result<Self, Failure> {
        let bases = profile.urls().map(|u| parse_url(u).map_err(Failure::usage)).collect::<Result<_, _>>()?;
        let mut client = Self::build(bases, profile.fingerprint.clone(), token, IDLE)?;
        client.hints = profile.networks.iter().filter_map(|n| n.hint.clone()).collect();
        Ok(client)
    }

    fn build(bases: Vec<Url>, fingerprint: Option<String>, token: String, idle: Duration) -> Result<Self, Failure> {
        let tls = trust::config(fingerprint)?;
        let builder = || {
            reqwest::Client::builder()
                .user_agent(concat!("verso/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .no_proxy()
                .use_preconfigured_tls(tls.clone())
        };
        let (http, transfer) = (builder().read_timeout(idle).build()?, builder().build()?);
        Ok(Self { http, transfer, idle, bases, base: Default::default(), token, hints: vec![] })
    }

    /// The server as the profile names it: its first address.
    pub fn server(&self) -> &str {
        self.bases[0].as_str()
    }

    /// The address that answered `/health` first, with the pinned key; if none did, the first one, so that its error
    /// is what the user sees.
    async fn base(&self) -> Url {
        if self.bases.len() < 2 {
            return self.bases[0].clone();
        }
        let mut chosen = self.base.lock().await;
        if let Some(base) = &*chosen {
            return base.clone();
        }
        let probes = self.bases.iter().map(|base| {
            Box::pin(async move {
                let url = base.join("health").map_err(|_| ())?;
                match self.http.get(url).timeout(PICK).send().await {
                    Ok(r) if r.status().is_success() => Ok(base.clone()),
                    _ => Err(()),
                }
            })
        });
        *chosen = futures_util::future::select_ok(probes).await.ok().map(|(base, _)| base);
        chosen.clone().unwrap_or_else(|| self.bases[0].clone())
    }

    /// Send a request and read a refusal as a failure.
    async fn answer(&self, request: RequestBuilder) -> Result<Response, Failure> {
        match request.send().await {
            Ok(response) => check(response).await,
            Err(e) => {
                *self.base.lock().await = None;
                // Only a station that could not be reached at all says what to turn on: an address that answered
                // too slowly or refused the key needs no network.
                let unreachable = e.is_connect() && trust::refusal(&e).is_none();
                let failure = Failure::from(e);
                Err(match unreachable {
                    true => self.hints.iter().fold(failure, |f, hint| f.with_hint_line(hint)),
                    false => failure,
                })
            }
        }
    }

    /// Path segments are encoded: an ID from the arguments cannot redirect the request to another route.
    async fn url(&self, path: &[&str]) -> Url {
        let mut url = self.base().await;
        url.path_segments_mut().expect("http URLs have a path").pop_if_empty().extend(["api", "v1"]).extend(path);
        url
    }

    async fn request(&self, method: Method, path: &[&str]) -> RequestBuilder {
        self.http.request(method, self.url(path).await).bearer_auth(&self.token)
    }

    /// Send a file. There is no overall time limit, only a stalled transfer is aborted.
    async fn send_file<T: DeserializeOwned>(
        &self,
        url: Url,
        media_type: &str,
        file: tokio::fs::File,
        size: u64,
        signature: Option<&Signature>,
    ) -> Result<T, Failure> {
        let (moved, mut seen) = tokio::sync::watch::channel(0u64);
        let stream = ReaderStream::with_capacity(file, 64 * 1024).inspect_ok(move |chunk| {
            moved.send_modify(|n| *n += chunk.len() as u64);
        });
        let request = self
            .transfer
            .post(url)
            .bearer_auth(&self.token)
            .header("content-type", media_type)
            .header("content-length", size);
        let request = match signature {
            Some(s) => request.header(verso_api::signature::HEADER, s.header()),
            None => request,
        };
        let request = request.body(reqwest::Body::wrap_stream(stream));
        let stalled = async {
            loop {
                let limit = if *seen.borrow_and_update() >= size { COMMIT.max(self.idle) } else { self.idle };
                match tokio::time::timeout(limit, seen.changed()).await {
                    Ok(Ok(())) => {}
                    // The stream has been read to the end and closed: only the response is left to wait for.
                    Ok(Err(_)) => return tokio::time::sleep(COMMIT).await,
                    Err(_) => return,
                }
            }
        };
        tokio::select! {
            r = async { Ok(self.answer(request).await?.json().await?) } => r,
            _ = stalled => Err(Failure::error("the transfer stopped: the station does not accept data")),
        }
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &[&str], query: &[(&str, String)]) -> Result<T, Failure> {
        let response = self.answer(self.request(Method::GET, path).await.query(query)).await?;
        Ok(response.json().await?)
    }

    pub async fn upload(&self, path: &Path) -> Result<Upload, Failure> {
        let local = |e| Failure::usage(format!("cannot read {}: {e}", path.display()));
        let file = tokio::fs::File::open(path).await.map_err(local)?;
        let meta = file.metadata().await.map_err(local)?;
        if !meta.is_file() {
            return Err(Failure::usage(format!("not a file: {}", path.display())));
        }
        // Find out about a bad token or size before sending: a refusal in mid-transfer could be lost when the connection closes.
        let limits = self.get::<Capabilities>(&["capabilities"], &[]).await?.limits;
        if meta.len() > limits.max_upload_bytes {
            let limit = limits.max_upload_bytes;
            let text = format!("{} is larger than the station's limit of {limit} bytes", path.display());
            return Err(Failure::usage(text).with_code("upload_too_large"));
        }
        if let Some(space) = limits.upload_space_bytes.filter(|space| meta.len() > *space) {
            let text = format!("the station's disk is nearly full: {space} bytes are left for uploads (storage_full)");
            return Err(Failure::error(text).with_code("storage_full"));
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut url = self.url(&["uploads"]).await;
        url.query_pairs_mut().append_pair("filename", &name);
        self.send_file(url, "application/octet-stream", file, meta.len(), None).await
    }

    /// One key for all attempts, so a retry after a lost response does not create a second resource.
    pub async fn create<T: DeserializeOwned>(
        &self,
        path: &[&str],
        body: &impl Serialize,
        key: &str,
    ) -> Result<T, Failure> {
        let mut attempt = 1;
        loop {
            let request = self.request(Method::POST, path).await.header("idempotency-key", key).json(body);
            match self.answer(request).await {
                Ok(response) => return Ok(response.json().await?),
                Err(failure) => {
                    if attempt == 3 || !failure.uncertain {
                        return Err(failure);
                    }
                    tokio::time::sleep(Duration::from_secs(attempt)).await;
                }
            }
            attempt += 1;
        }
    }

    /// An action on a resource (`start`, `cancel`): the server itself makes a retry safe.
    pub async fn act<T: DeserializeOwned>(&self, path: &[&str]) -> Result<T, Failure> {
        Ok(self.answer(self.request(Method::POST, path).await).await?.json().await?)
    }

    pub async fn post<T: DeserializeOwned>(&self, path: &[&str], body: &impl Serialize) -> Result<T, Failure> {
        Ok(self.answer(self.request(Method::POST, path).await.json(body)).await?.json().await?)
    }

    /// A change of the station answers once it is done: a model loads for minutes, an update downloads. The `http`
    /// client would give up on the silence.
    pub async fn change<T: DeserializeOwned>(&self, path: &[&str], body: &impl Serialize) -> Result<T, Failure> {
        let request = self.transfer.post(self.url(path).await).bearer_auth(&self.token).timeout(CHANGE);
        Ok(self.answer(request.json(body)).await?.json().await?)
    }

    pub async fn patch<T: DeserializeOwned>(&self, path: &[&str], body: &impl Serialize) -> Result<T, Failure> {
        Ok(self.answer(self.request(Method::PATCH, path).await.json(body)).await?.json().await?)
    }

    pub async fn delete<T: DeserializeOwned>(&self, path: &[&str], query: &[(&str, &str)]) -> Result<T, Failure> {
        Ok(self.answer(self.request(Method::DELETE, path).await.query(query)).await?.json().await?)
    }

    /// A raw request, as `verso api` sends it: the path is the server's own, kept after the base's prefix, so
    /// `https://h/verso/` with `/api/v1/runs?x=1` is `https://h/verso/api/v1/runs?x=1`. The `transfer` client has no
    /// read timeout, and the answer goes through `check` like every other.
    pub async fn raw(&self, method: Method, path_and_query: &str, body: Option<Vec<u8>>) -> Result<Response, Failure> {
        self.raw_with(method, path_and_query, body, &[]).await
    }

    /// `raw` with extra headers, such as `X-Verso-Tools`, which asks the station to run the tool calls itself.
    pub async fn raw_with(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Vec<u8>>,
        headers: &[(&str, &str)],
    ) -> Result<Response, Failure> {
        let (path, query) = match path_and_query.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (path_and_query, None),
        };
        let mut url = self.base().await;
        let prefix = url.path().trim_end_matches('/').to_owned();
        url.set_path(&format!("{prefix}{path}"));
        url.set_query(query);
        let mut request = self.transfer.request(method, url).bearer_auth(&self.token);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = match body {
            Some(body) => request.header("content-type", "application/json").body(body),
            None => request,
        };
        self.answer(request).await
    }

    pub async fn import_tool(
        &self,
        package: std::fs::File,
        signature: Option<Signature>,
    ) -> Result<ToolVersion, Failure> {
        // Permissions before sending, as with ordinary files.
        self.get::<InstalledToolList>(&["admin", "tools"], &[]).await?;
        let size = package.metadata()?.len();
        let url = self.url(&["admin", "tools", "import"]).await;
        let package = tokio::fs::File::from_std(package);
        self.send_file(url, "application/x-tar", package, size, signature.as_ref()).await
    }

    pub async fn content(&self, artifact_id: &str) -> Result<Response, Failure> {
        self.content_from(artifact_id, 0).await
    }

    /// The contents of a file from `offset` on: `Range: bytes=offset-`, which lets a broken download continue.
    /// A zero offset sends no header.
    pub async fn content_from(&self, artifact_id: &str, offset: u64) -> Result<Response, Failure> {
        let request = self.request(Method::GET, &["artifacts", artifact_id, "content"]).await;
        let request = match offset {
            0 => request,
            n => request.header("range", format!("bytes={n}-")),
        };
        self.answer(request).await
    }
}

async fn check(response: Response) -> Result<Response, Failure> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    // The body is read once: what the answer says is told of, whether it is a Verso `Problem` or not.
    let body = response.bytes().await.unwrap_or_default();
    let problem = match serde_json::from_slice::<Problem>(&body) {
        Ok(problem) => problem,
        Err(_) => return Err(other_failure(status, &body)),
    };
    let text = format!("{} ({}, request {})", problem.detail, problem.code, problem.request_id);
    let failure = match (status, problem.code.as_str()) {
        (_, "confirmation_required") => Failure::user(format!(
            "{text}\nthis stops work on the station, which may be the user's: ask the user, then repeat with --yes"
        )),
        (_, "station_busy") => Failure::user(text),
        // The chat engine is not running: starting it stops other work on the station, which may be the user's.
        (_, "engine_unavailable") => Failure::user(format!(
            "{text}\nthe engine is not running: see verso station status; starting it may stop other work on the \
             station, which may be the user's: ask the user"
        )),
        // A definite answer: the server has no station driver.
        (_, "station_control_unavailable") => Failure::error(text),
        // The connection broke while the file was being sent: sending it again is safe.
        (_, "upload_interrupted") => Failure::unreachable(text),
        (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _) => Failure::auth(text),
        (StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY, _)
        | (StatusCode::PAYLOAD_TOO_LARGE | StatusCode::METHOD_NOT_ALLOWED, _) => Failure::usage(text),
        (status, _) if status.is_server_error() && status != StatusCode::INSUFFICIENT_STORAGE => {
            Failure::unreachable(text)
        }
        _ => Failure::error(text),
    };
    Err(failure.with_code(problem.code))
}

/// A failure the answer is no Verso `Problem`: `/v1/...`, as `verso chat` and `verso api` use it, passes the
/// engine's own error through in the OpenAI shape, so the agent is told why the request failed; anything else is
/// said as far as it goes.
fn other_failure(status: StatusCode, body: &[u8]) -> Failure {
    if let Some((message, code)) = openai_error(body) {
        let text = format!("HTTP {status}: {message}");
        let failure = if status.is_client_error() {
            Failure::usage(text)
        } else if status.is_server_error() {
            Failure::unreachable(text)
        } else {
            Failure::error(text)
        };
        return match code {
            Some(code) => failure.with_code(code),
            None => failure,
        };
    }
    let text = match snippet(body) {
        Some(part) => format!("unexpected response: HTTP {status}. Is this Verso Station? The body: {part}"),
        None => format!("unexpected response: HTTP {status}. Is this Verso Station?"),
    };
    if status.is_server_error() { Failure::unreachable(text) } else { Failure::error(text) }
}

/// The message of an error in the OpenAI shape, and its code when that code is a string: `{"error": {"message": ..,
/// "code": .., "type": ..}}`, also `{"error": ".."}` and a top-level `{"message": ".."}`.
fn openai_error(body: &[u8]) -> Option<(String, Option<String>)> {
    let value = serde_json::from_slice::<Value>(body).ok()?;
    let (message, code) = match value.get("error") {
        Some(Value::String(message)) => (message.clone(), None),
        Some(error) => (
            error.get("message").and_then(Value::as_str).map(str::to_owned)?,
            error
                .get("code")
                .and_then(Value::as_str)
                .or_else(|| error.get("type").and_then(Value::as_str))
                .map(str::to_owned),
        ),
        None => (value.get("message").and_then(Value::as_str).map(str::to_owned)?, None),
    };
    Some((message, code))
}

/// The body as far as one line goes: its first 200 characters, lossy UTF-8, every run of whitespace a single space.
fn snippet(body: &[u8]) -> Option<String> {
    let mut text = String::new();
    let mut space = false;
    for c in String::from_utf8_lossy(body).chars().take(200) {
        if c.is_whitespace() {
            space = !text.is_empty();
            continue;
        }
        if space {
            text.push(' ');
            space = false;
        }
        text.push(c);
    }
    match text.is_empty() {
        true => None,
        false => Some(text),
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// The server reads the body in chunks with pauses and stops reading after `stop_after` bytes.
    async fn upload_to_slow_server(stop_after: usize) -> Result<Upload, Failure> {
        const SIZE: usize = 24 << 20;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (mut buf, mut got) = (vec![0; 2 << 20], 0);
            let reply = |status: &str, body: &str| {
                format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n{body}", body.len()).into_bytes()
            };
            let limits = r#"{"max_upload_bytes":99999999,"upload_ttl_seconds":1}"#;
            let caps = format!(r#"{{"server_version":"","api_version":"v1","features":[],"limits":{limits}}}"#);
            assert!(socket.read(&mut buf).await.unwrap() > 0);
            socket.write_all(&reply("200 OK", &caps)).await.unwrap();
            // The upload uses another client, that is, another connection.
            let (mut socket, _) = listener.accept().await.unwrap();
            while got < SIZE {
                if got >= stop_after {
                    std::future::pending::<()>().await;
                }
                let mut part = 0;
                while part < buf.len() && got < SIZE {
                    let n = socket.read(&mut buf).await.unwrap();
                    part += n;
                    got += n;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            let body = r#"{"upload_id":"u","name":"n","size":1,"expires_at":""}"#;
            socket.write_all(&reply("201 Created", body)).await.unwrap();
        });
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(SIZE as u64).unwrap();
        Client::build(vec![base], None, "t".into(), Duration::from_millis(600)).unwrap().upload(file.path()).await
    }

    #[tokio::test]
    async fn slow_upload_outlives_idle_timeout_but_stalled_one_stops() {
        let started = std::time::Instant::now();
        assert_eq!(upload_to_slow_server(usize::MAX).await.unwrap().upload_id, "u");
        assert!(started.elapsed() > Duration::from_millis(1200), "the transfer must outlast the idle limit");
        assert!(upload_to_slow_server(4 << 20).await.is_err());
    }

    /// A bridge outlives the network it started in: at home one address answers, away from it only the other.
    #[tokio::test]
    async fn another_address_is_taken_when_the_first_is_gone() {
        async fn station() -> (Url, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            let serve = tokio::spawn(async move {
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut buf = [0; 4096];
                    if socket.read(&mut buf).await.unwrap_or(0) > 0 {
                        let answer = b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 2\r\n\r\n{}";
                        let _ = socket.write_all(answer).await;
                    }
                }
            });
            (base, serve)
        }
        let (home, at_home) = station().await;
        let (away, _away) = station().await;
        let client = Client::build(vec![home.clone(), away.clone()], None, "t".into(), IDLE).unwrap();
        *client.base.lock().await = Some(home.clone());
        client.get::<Value>(&["me"], &[]).await.unwrap();
        assert_eq!(client.base().await, home, "an address that answers is kept");
        at_home.abort();
        let _ = at_home.await;
        assert!(client.get::<Value>(&["me"], &[]).await.is_err());
        client.get::<Value>(&["me"], &[]).await.unwrap();
        assert_eq!(client.base().await, away);
    }

    #[test]
    fn plain_http_only_for_loopback() {
        for good in ["http://127.0.0.1:8790", "http://[::1]:8790", "http://localhost:1", "https://home.example"] {
            assert!(parse_url(good).is_ok(), "{good}");
        }
        for bad in ["http://192.168.1.2:8790", "http://127.0.0.1.evil.example", "ftp://localhost", "home"] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_engine_s_own_error_reaches_the_agent() {
        let f = other_failure(
            StatusCode::BAD_REQUEST,
            br#"{"error": {"message": "the context is too long", "type": "invalid_request_error", "code": 400}}"#,
        );
        assert_eq!(f.exit, 2);
        assert_eq!(f.message, "HTTP 400 Bad Request: the context is too long");
        // A code that is not a string is passed over for the type.
        assert_eq!(f.code.as_deref(), Some("invalid_request_error"));
        let short = other_failure(StatusCode::BAD_GATEWAY, br#"{"error": "the engine is down"}"#);
        assert_eq!(short.exit, 5);
        assert_eq!(short.message, "HTTP 502 Bad Gateway: the engine is down");
        let plain = other_failure(StatusCode::BAD_REQUEST, br#"{"message": "no such run"}"#);
        assert_eq!(plain.exit, 2);
        assert_eq!(plain.message, "HTTP 400 Bad Request: no such run");
        assert_eq!(plain.code, None);
    }

    #[test]
    fn an_answer_that_is_no_json_is_said_as_far_as_it_goes() {
        const HEAD: &str = "unexpected response: HTTP 502 Bad Gateway. Is this Verso Station?";
        let f = other_failure(StatusCode::BAD_GATEWAY, b"<html>  bad\ngateway </html>");
        assert_eq!(f.exit, 5);
        assert_eq!(f.message, format!("{HEAD} The body: <html> bad gateway </html>"));
        let empty = other_failure(StatusCode::NOT_FOUND, b"");
        assert_eq!(empty.exit, 1);
        assert_eq!(empty.message, "unexpected response: HTTP 404 Not Found. Is this Verso Station?");
        assert_eq!(empty.code, None);
        let cut = "x".repeat(200);
        let long = other_failure(StatusCode::BAD_REQUEST, &[b'x'; 300]);
        assert_eq!(long.exit, 1);
        assert!(long.message.ends_with(&format!("The body: {cut}")), "{}", long.message);
    }
}
