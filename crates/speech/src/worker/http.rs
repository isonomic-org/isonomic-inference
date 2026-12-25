// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The worker's HTTP surface.

use std::convert::Infallible;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use isonomic_inference_core::Clock;
use isonomic_speech_client::wire::{listening_line, ErrorBody, Open, Opened, MAX_AUDIO_BYTES};
use serde::Serialize;
use tokio::net::TcpListener;

use super::hub::{Hub, Refusal};
use crate::audio;
use crate::error::SpeechError;
use crate::speech::Speech;

type Reply = Response<Full<Bytes>>;

struct Server {
    key: String,
    /// Set once the models are loaded.
    hub: OnceLock<Arc<Hub>>,
}

/// Serve on `listener`, which must be on loopback, to callers that send
/// `key`. `load` runs once the worker listens; until it is done every
/// request is answered 503. Returns only when loading fails.
pub async fn serve(
    listener: TcpListener,
    key: String,
    clock: Arc<dyn Clock>,
    load: impl FnOnce() -> Result<Speech, SpeechError> + Send + 'static,
) -> Result<Infallible, SpeechError> {
    let failed = |e: String| SpeechError::Failed(e);
    let addr = listener.local_addr().map_err(|e| failed(e.to_string()))?;
    if !addr.ip().is_loopback() {
        return Err(failed(format!("{addr} is not a loopback address")));
    }
    if key.is_empty() {
        return Err(failed("no secret was given".into()));
    }
    let server = Arc::new(Server {
        key,
        hub: OnceLock::new(),
    });
    println!("{}", listening_line(addr));
    let accepting = tokio::spawn(accept(listener, Arc::clone(&server), Arc::clone(&clock)));
    let _stop = AbortOnDrop(accepting);
    let speech = tokio::task::spawn_blocking(load);
    let speech = speech.await.map_err(|e| failed(e.to_string()))??;
    let hub = Hub::start(speech, clock)?;
    let _close = CloseOnDrop(Arc::clone(&hub));
    let _ = server.hub.set(Arc::clone(&hub));
    println!("models loaded");
    hub.sweep().await;
    unreachable!("the sweep never ends")
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct CloseOnDrop(Arc<Hub>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

async fn accept(listener: TcpListener, server: Arc<Server>, clock: Arc<dyn Clock>) {
    loop {
        let Ok((socket, _)) = listener.accept().await else {
            // Out of file handles, most likely: do not spin on it.
            clock.sleep(Duration::from_millis(100)).await;
            continue;
        };
        let _ = socket.set_nodelay(true);
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            let service = service_fn(move |request| {
                let server = Arc::clone(&server);
                async move { Ok::<_, Infallible>(server.answer(request).await) }
            });
            // A caller that hangs up is not an error of ours.
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(socket), service)
                .await;
        });
    }
}

impl Server {
    async fn answer(&self, request: Request<Incoming>) -> Reply {
        let hub = self.hub.get();
        if request.method() == Method::GET && request.uri().path() == "/health" {
            return match hub {
                Some(hub) if hub.healthy() => json(StatusCode::OK, &"ready"),
                Some(_) => error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "speech.failed",
                    "a model does not answer",
                ),
                None => loading(),
            };
        }
        if !self.admits(&request) {
            return error(
                StatusCode::UNAUTHORIZED,
                "speech.unauthorized",
                "wrong secret",
            );
        }
        match hub {
            Some(hub) => route(hub, request).await.unwrap_or_else(refused),
            None => loading(),
        }
    }

    fn admits(&self, request: &Request<Incoming>) -> bool {
        let sent = request.headers().get(AUTHORIZATION);
        let sent = sent.and_then(|v| v.as_bytes().strip_prefix(b"Bearer "));
        sent.is_some_and(|sent| same(sent, self.key.as_bytes()))
    }
}

/// Compare without telling, by the time it takes, where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

async fn route(hub: &Arc<Hub>, request: Request<Incoming>) -> Result<Reply, Refusal> {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let seen = seen(request.uri().query())?;
    let Some(rest) = path.strip_prefix("/v1/streams") else {
        return Ok(not_found());
    };
    if rest.is_empty() {
        if method != Method::POST {
            return Ok(not_found());
        }
        let body = read(request).await?;
        let Ok(open) = serde_json::from_slice::<Open>(&body) else {
            return Err(Refusal::Unreadable("the body is not a stream to open"));
        };
        let id = blocking(hub, move |hub| hub.open(&open.language, open.rules)).await?;
        let stream = id.to_string();
        return Ok(json(StatusCode::OK, &Opened { stream }));
    }
    let mut parts = rest.trim_start_matches('/').splitn(2, '/');
    let id = parts.next().and_then(|id| id.parse::<u64>().ok());
    let id = id.ok_or(Refusal::UnknownStream)?;
    match (method, parts.next()) {
        (Method::POST, Some("audio")) => {
            let body = read(request).await?;
            if body.len() % 2 != 0 {
                return Err(Refusal::Speech(SpeechError::BadAudio));
            }
            let progress = blocking(hub, move |hub| {
                let samples: Vec<i16> = body
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect();
                hub.feed(id, seen, &audio::from_i16(&samples))
            });
            Ok(json(StatusCode::OK, &progress.await?))
        }
        (Method::POST, Some("finish")) => {
            blocking(hub, move |hub| hub.end(id)).await?;
            Ok(json(StatusCode::OK, &hub.drained(id, seen).await?))
        }
        (Method::DELETE, None) => {
            hub.discard(id)?;
            Ok(json(StatusCode::OK, &()))
        }
        _ => Ok(not_found()),
    }
}

/// How many results of the stream the caller has received.
fn seen(query: Option<&str>) -> Result<u64, Refusal> {
    let Some(query) = query else { return Ok(0) };
    let count = query.strip_prefix("seen=").and_then(|n| n.parse().ok());
    count.ok_or(Refusal::Unreadable("the query is not seen=<count>"))
}

/// Run a step that uses the detection model off the runtime's own threads.
async fn blocking<T: Send + 'static>(
    hub: &Arc<Hub>,
    step: impl FnOnce(&Hub) -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    let hub = Arc::clone(hub);
    let done = tokio::task::spawn_blocking(move || step(&hub)).await;
    done.unwrap_or_else(|e| Err(Refusal::Speech(SpeechError::Failed(e.to_string()))))
}

async fn read(request: Request<Incoming>) -> Result<Bytes, Refusal> {
    let body = Limited::new(request.into_body(), MAX_AUDIO_BYTES);
    match body.collect().await {
        Ok(body) => Ok(body.to_bytes()),
        Err(e) if e.is::<LengthLimitError>() => Err(Refusal::TooLarge),
        Err(_) => Err(Refusal::Unreadable("the body could not be read")),
    }
}

fn refused(refusal: Refusal) -> Reply {
    match refusal {
        Refusal::Speech(e) => {
            let status = match e {
                SpeechError::Failed(_) | SpeechError::Model(_) => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::BAD_REQUEST,
            };
            error(status, e.code(), &e.to_string())
        }
        Refusal::Detection(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "speech.detection",
            &e.to_string(),
        ),
        Refusal::Unreadable(why) => error(StatusCode::BAD_REQUEST, "speech.request", why),
        Refusal::TooLarge => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "speech.too_long",
            "too much sound in one request",
        ),
        Refusal::TooManyStreams => error(
            StatusCode::TOO_MANY_REQUESTS,
            "speech.busy",
            "too many streams are open",
        ),
        Refusal::UnknownStream => error(
            StatusCode::NOT_FOUND,
            "speech.unknown_stream",
            "no such stream is open",
        ),
        Refusal::Ended => error(
            StatusCode::CONFLICT,
            "speech.ended",
            "the stream takes no more sound",
        ),
    }
}

fn loading() -> Reply {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "speech.loading",
        "the models are being loaded",
    )
}

fn not_found() -> Reply {
    error(StatusCode::NOT_FOUND, "speech.request", "no such request")
}

fn error(status: StatusCode, code: &str, message: &str) -> Reply {
    let body = ErrorBody {
        code: code.to_string(),
        message: message.to_string(),
    };
    json(status, &body)
}

fn json(status: StatusCode, body: &impl Serialize) -> Reply {
    let body = serde_json::to_vec(body).expect("the wire types always serialize");
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("a fixed header is valid")
}
