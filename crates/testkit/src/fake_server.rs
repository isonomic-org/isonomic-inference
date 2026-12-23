// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A fake model server: the HTTP surface of the llama.cpp server that this
//! workspace uses (`/health`, `/v1/chat/completions` as an event stream,
//! `/v1/embeddings`), running in the test process on a loopback port. A chat
//! request that turns reasoning on (`chat_template_kwargs.enable_thinking`)
//! is answered with a reasoning delta first; the last chunk of a text reply
//! carries fixed `timings` ([`FAKE_TIMINGS`]). A chat request that offers
//! tools is answered with two tool calls, their argument fragments
//! interleaved, ending with `finish_reason: "tool_calls"`. An embeddings
//! request gets one vector per input (see [`fake_embedding`]), listed last
//! input first with each item's `index`, and an input over
//! [`FAKE_EMBED_INPUT_LIMIT`] bytes is refused as too large, like the real
//! server refuses an input over its batch size. A rerank request
//! (`/v1/rerank`) gets one score per document (see [`fake_rerank_score`]),
//! best first with each item's `index`, as the real server sorts them. A
//! plain completion (`/completion`) writes a token whenever the test says so
//! ([`FakeModelServer::next_token`]).

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// The longest embeddings input, in bytes, the fake server accepts.
pub const FAKE_EMBED_INPUT_LIMIT: usize = 256;

/// What the fake server says every text reply cost, as the numbers of its
/// `timings`: prompt tokens reused and read, tokens written, and the two
/// times in milliseconds.
pub const FAKE_TIMINGS: (u32, u32, u32, u64, u64) = (30, 10, 2, 50, 100);

/// The fake server's vector for an embeddings input: its length in bytes
/// over ten, then 0.2. For `"x"` that is `[0.1, 0.2]`.
pub fn fake_embedding(input: &str) -> Vec<f32> {
    vec![(input.len() as f64 / 10.0) as f32, 0.2]
}

/// The fake server's score for a document against a query: how many of
/// the query's words it contains.
pub fn fake_rerank_score(query: &str, document: &str) -> f32 {
    let words: Vec<String> = document.split_whitespace().map(str::to_lowercase).collect();
    query
        .split_whitespace()
        .filter(|w| words.contains(&w.to_lowercase()))
        .count() as f32
}

/// One request the fake server received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    /// Method and path, for example `POST /v1/chat/completions`.
    pub request: String,
    /// Value of the `Authorization` header, if one was sent.
    pub authorization: Option<String>,
    /// The request body.
    pub body: String,
}

struct State {
    hung: AtomicBool,
    hold_stream: AtomicBool,
    hold_embeddings: AtomicBool,
    embeddings_seen: std::sync::atomic::AtomicUsize,
    require_bearer: AtomicBool,
    release: watch::Sender<u64>,
    requests: Mutex<Vec<Recorded>>,
}

/// Handle to a running fake server. Dropping it stops the server.
pub struct FakeModelServer {
    addr: SocketAddr,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}

impl FakeModelServer {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (release, _) = watch::channel(0);
        let state = Arc::new(State {
            hung: AtomicBool::new(false),
            hold_stream: AtomicBool::new(false),
            hold_embeddings: AtomicBool::new(false),
            embeddings_seen: std::sync::atomic::AtomicUsize::new(0),
            require_bearer: AtomicBool::new(false),
            release,
            requests: Mutex::new(Vec::new()),
        });
        let shared = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(sock, Arc::clone(&shared)));
            }
        });
        Self { addr, state, task }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// While hung, the server accepts connections and never answers.
    pub fn set_hung(&self, hung: bool) {
        self.state.hung.store(hung, Ordering::SeqCst);
        if !hung {
            self.state.release.send_modify(|n| *n += 1);
        }
    }

    /// Answer 401 to `/v1/*` requests that carry no bearer token, as the real
    /// server does when started with an API key.
    pub fn require_bearer(&self, required: bool) {
        self.state.require_bearer.store(required, Ordering::SeqCst);
    }

    /// Make the next chat stream stop after its first event until
    /// [`release_stream`](Self::release_stream) is called.
    pub fn hold_stream_after_first_event(&self) {
        self.state.hold_stream.store(true, Ordering::SeqCst);
    }

    pub fn release_stream(&self) {
        self.state.hold_stream.store(false, Ordering::SeqCst);
        self.state.release.send_modify(|n| *n += 1);
    }

    /// Make every embeddings request after the next one wait, unanswered,
    /// until [`release_embeddings`](Self::release_embeddings) is called.
    pub fn hold_embeddings_after_first_request(&self) {
        self.state.embeddings_seen.store(0, Ordering::SeqCst);
        self.state.hold_embeddings.store(true, Ordering::SeqCst);
    }

    pub fn release_embeddings(&self) {
        self.state.hold_embeddings.store(false, Ordering::SeqCst);
        self.state.release.send_modify(|n| *n += 1);
    }

    /// Let every running plain completion (`/completion`) write one more
    /// token.
    pub fn next_token(&self) {
        self.state.release.send_modify(|n| *n += 1);
    }

    /// Every request received so far, in order.
    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    /// The requests whose method and path equal `request`.
    pub fn requests_to(&self, request: &str) -> Vec<Recorded> {
        let all = self.requests();
        all.into_iter().filter(|r| r.request == request).collect()
    }
}

impl Drop for FakeModelServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

const SSE_REASONING: &str = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Thinking.\"},\"finish_reason\":null}]}\n\n";
const SSE_FIRST: &str =
    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"},\"finish_reason\":null}]}\n\n";
const SSE_REST: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":null}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
    "\"timings\":{\"cache_n\":30,\"prompt_n\":10,\"prompt_ms\":50.0,",
    "\"predicted_n\":2,\"predicted_ms\":100.0}}\n\n",
    "data: [DONE]\n\n",
);

/// The answer to a request that offers tools: `read_file` on `a.txt` (call
/// 0) and `list_dir` on `.` (call 1), split across several events.
const SSE_TOOL_CALLS: &str = concat!(
    r#"data: {"choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read_file","arguments":""}}]},"finish_reason":null}]}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"pa"}}]},"finish_reason":null}]}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","type":"function","function":{"name":"list_dir","arguments":"{\"dir"}}]},"finish_reason":null}]}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.txt\"}"}}]},"finish_reason":null}]}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"\":\".\"}"}}]},"finish_reason":null}]}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
    "\n\n",
    "data: [DONE]\n\n",
);

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Wait until `flag` is clear.
async fn wait_clear(state: &State, flag: &AtomicBool) {
    let mut released = state.release.subscribe();
    while flag.load(Ordering::SeqCst) {
        if released.changed().await.is_err() {
            return;
        }
    }
}

async fn serve(mut sock: TcpStream, state: Arc<State>) {
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = sock.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 65536 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let header = |name: &str| {
        head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    };
    let content_length = header("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() - header_end < content_length {
        let n = sock.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let request_line = head.lines().next().unwrap_or_default();
    let request = request_line
        .rsplit_once(' ')
        .map(|(left, _)| left.to_string())
        .unwrap_or_default();
    let authorization = header("authorization");
    state.requests.lock().unwrap().push(Recorded {
        request: request.clone(),
        authorization: authorization.clone(),
        body: String::from_utf8_lossy(&buf[header_end..]).to_string(),
    });

    if state.hung.load(Ordering::SeqCst) {
        wait_clear(&state, &state.hung).await;
        return;
    }

    let has_bearer = authorization.is_some_and(|v| v.starts_with("Bearer ") && v.len() > 7);
    if request.contains(" /v1/") && state.require_bearer.load(Ordering::SeqCst) && !has_bearer {
        let body = "{\"error\":{\"code\":401,\"message\":\"Invalid API Key\"}}";
        let _ = sock
            .write_all(json_response("401 Unauthorized", body).as_bytes())
            .await;
        return;
    }

    match request.as_str() {
        "GET /health" => {
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        }
        "POST /v1/chat/completions" => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                        Connection: close\r\n\r\n";
            let _ = sock.write_all(head.as_bytes()).await;
            // Like the real server: a request that turns reasoning on gets
            // the model's reasoning first, in its own field.
            let body = String::from_utf8_lossy(&buf[header_end..]);
            let compact = body.replace(' ', "");
            if compact.contains("\"tools\":[{") {
                let _ = sock.write_all(SSE_TOOL_CALLS.as_bytes()).await;
                return;
            }
            if compact.contains("\"enable_thinking\":true") {
                let _ = sock.write_all(SSE_REASONING.as_bytes()).await;
            }
            let _ = sock.write_all(SSE_FIRST.as_bytes()).await;
            let _ = sock.flush().await;
            wait_clear(&state, &state.hold_stream).await;
            let _ = sock.write_all(SSE_REST.as_bytes()).await;
        }
        "POST /completion" => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                        Connection: close\r\n\r\n";
            let _ = sock.write_all(head.as_bytes()).await;
            let mut released = state.release.subscribe();
            // One token, then one more for every release, 100 ms apart by
            // the server's own account, until the caller hangs up.
            for n in 1u32.. {
                let event = completion_event(n);
                if sock.write_all(event.as_bytes()).await.is_err() {
                    return;
                }
                let _ = sock.flush().await;
                tokio::select! {
                    changed = released.changed() => if changed.is_err() { return },
                    read = sock.read(&mut tmp) => if read.unwrap_or(0) == 0 { return },
                }
            }
        }
        "POST /v1/embeddings" => {
            if state.embeddings_seen.fetch_add(1, Ordering::SeqCst) > 0 {
                wait_clear(&state, &state.hold_embeddings).await;
            }
            let (status, body) = embeddings_reply(&buf[header_end..]);
            let _ = sock
                .write_all(json_response(status, &body).as_bytes())
                .await;
        }
        "POST /v1/rerank" => {
            let (status, body) = rerank_reply(&buf[header_end..]);
            let _ = sock
                .write_all(json_response(status, &body).as_bytes())
                .await;
        }
        _ => {
            let _ = sock
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    }
}

/// The `n`th event of a plain completion that reports its timings with
/// every token. The clock starts at the first token, as the real server's.
fn completion_event(n: u32) -> String {
    let ms = (n - 1) * 100;
    format!(
        "data: {{\"content\":\"x\",\"stop\":false,\"timings\":{{\"cache_n\":0,\"prompt_n\":9,\
         \"prompt_ms\":90.0,\"predicted_n\":{n},\"predicted_ms\":{ms}.0}}}}\n\n"
    )
}

/// The status and body for an embeddings request body.
fn embeddings_reply(body: &[u8]) -> (&'static str, String) {
    let inputs: Vec<String> = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| serde_json::from_value(v["input"].clone()).ok())
        .unwrap_or_default();
    if inputs.iter().any(|i| i.len() > FAKE_EMBED_INPUT_LIMIT) {
        let error = serde_json::json!({ "error": {
            "code": 400,
            "message": "input is too large to process. increase the physical batch size",
            "type": "invalid_request_error",
        }});
        return ("400 Bad Request", error.to_string());
    }
    let data: Vec<serde_json::Value> = inputs
        .iter()
        .enumerate()
        .rev()
        .map(|(index, input)| {
            serde_json::json!({
                "object": "embedding",
                "index": index,
                "embedding": fake_embedding(input),
            })
        })
        .collect();
    let reply = serde_json::json!({ "object": "list", "data": data });
    ("200 OK", reply.to_string())
}

/// The status and body for a rerank request body: best score first. A
/// document over [`FAKE_EMBED_INPUT_LIMIT`] bytes is refused as too large.
fn rerank_reply(body: &[u8]) -> (&'static str, String) {
    let request: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let query = request["query"].as_str().unwrap_or_default();
    let documents: Vec<String> =
        serde_json::from_value(request["documents"].clone()).unwrap_or_default();
    if documents.iter().any(|d| d.len() > FAKE_EMBED_INPUT_LIMIT) {
        let error = serde_json::json!({ "error": {
            "code": 400,
            "message": "input is too large to process. increase the physical batch size",
            "type": "invalid_request_error",
        }});
        return ("400 Bad Request", error.to_string());
    }
    let mut scored: Vec<(usize, f32)> = documents
        .iter()
        .map(|d| fake_rerank_score(query, d))
        .enumerate()
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let results: Vec<serde_json::Value> = scored
        .into_iter()
        .map(|(index, score)| serde_json::json!({ "index": index, "relevance_score": score }))
        .collect();
    let reply = serde_json::json!({ "object": "list", "results": results });
    ("200 OK", reply.to_string())
}

fn json_response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}
