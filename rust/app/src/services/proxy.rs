use std::convert::Infallible;
use std::error::Error as StdError;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use futures_util::{StreamExt, TryStreamExt};
use http_body_util::{BodyExt, Empty, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::header::{
    ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderMap, HeaderName,
    IF_RANGE, LAST_MODIFIED, LOCATION, RANGE,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use reqwest::redirect::Policy;
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use url::Url;

const MAX_REDIRECTS: usize = 5;
const MAX_ACTIVE_UPSTREAM_STREAMS: usize = 8;
const FORWARDED_REQUEST_HEADERS: &[HeaderName] = &[RANGE, IF_RANGE];
const FORWARDED_RESPONSE_HEADERS: &[HeaderName] = &[
    ACCEPT_RANGES,
    CONTENT_LENGTH,
    CONTENT_RANGE,
    CONTENT_TYPE,
    ETAG,
    LAST_MODIFIED,
];

type BoxError = Box<dyn StdError + Send + Sync>;
type ProxyBody = UnsyncBoxBody<Bytes, BoxError>;

#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    #[error("Jellyfin returned an unsupported SDR playlist")]
    InvalidPlaylist,
    #[error("playback proxy only accepts GET and HEAD")]
    MethodNotAllowed,
    #[error("upstream redirect is invalid")]
    InvalidRedirect,
    #[error("upstream redirect changed origin")]
    CrossOriginRedirect,
    #[error("upstream redirect downgraded HTTPS")]
    HttpsDowngrade,
    #[error("too many upstream redirects")]
    TooManyRedirects,
    #[error("playback proxy session ended")]
    Cancelled,
    #[error("upstream request failed")]
    Upstream(#[source] reqwest::Error),
    #[error("proxy listener failed")]
    Listener(#[source] std::io::Error),
    #[error("operating-system randomness failed")]
    Random(#[source] getrandom::Error),
}

#[derive(Clone)]
pub struct PlaybackOrigin {
    pub url: Url,
    /// Origin-only headers such as Jellyfin's authorization header. They are
    /// never copied to redirected origins or reflected to the local caller.
    pub headers: reqwest::header::HeaderMap,
}

/// Remember the first upstream failure before mpv collapses HTTP and
/// decoder errors into an END_FILE. This belongs to one source session.
#[derive(Clone, Debug, Default)]
pub struct StreamHealth(Arc<AtomicU16>);

impl StreamHealth {
    fn record(&self, status: Option<StatusCode>) {
        let code = status.map_or(1, |s| s.as_u16());
        let _ = self
            .0
            .compare_exchange(0, code, Ordering::Release, Ordering::Relaxed);
    }

    pub fn failure(&self) -> Option<super::color::Failure> {
        match self.0.load(Ordering::Acquire) {
            0 => None,
            1 => Some(super::color::Failure::Network),
            code => Some(super::color::Failure::Http(code)),
        }
    }
}

pub struct ProxySession {
    pub health: StreamHealth,
    local_url: Url,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl ProxySession {
    pub fn local_url(&self) -> &Url {
        &self.local_url
    }

    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.task.await;
    }
}

#[derive(Clone)]
struct ProxyState {
    health: StreamHealth,
    client: reqwest::Client,
    origin: PlaybackOrigin,
    secret_path: Arc<str>,
    cancel: CancellationToken,
    upstream_limit: Arc<Semaphore>,
    playlist: Option<Arc<Playlist>>,
}

/// The one HLS shape requested for the SDR fallback. Never pass an upstream
/// playlist to mpv: even relative references can contain Jellyfin tokens.
/// Rebuild a VOD playlist from numbers only, and use only the negotiated
/// origin and query for its segments.
struct Playlist {
    body: Bytes,
    times: Vec<(u64, u64)>,
}

impl Playlist {
    fn parse(text: &str) -> Option<Self> {
        let mut times = Vec::new();
        let mut duration = None;
        let mut maximum = 0.0_f64;
        let mut segments = String::new();
        let mut lines = text.lines();
        if lines.next()? != "#EXTM3U" {
            return None;
        }
        for line in lines {
            if let Some(value) = line.strip_prefix("#EXTINF:") {
                let seconds = value.split_once(',')?.0.parse::<f64>().ok()?;
                if !seconds.is_finite()
                    || seconds <= 0.0
                    || seconds > 120.0
                    || duration.replace(seconds).is_some()
                {
                    return None;
                }
                maximum = maximum.max(seconds);
            } else if line.starts_with("#EXT-X-KEY:") || line.starts_with("#EXT-X-MAP:") {
                return None;
            } else if line == "#EXT-X-ENDLIST" && !times.is_empty() && duration.is_none() {
                let body = format!(
                    "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n{segments}#EXT-X-ENDLIST\n",
                    maximum.ceil()
                );
                return Some(Self {
                    body: body.into(),
                    times,
                });
            } else if !line.starts_with('#') && !line.is_empty() {
                let index = times.len();
                let (path, query) = line.split_once('?')?;
                if path != format!("hls1/main/{index}.ts") {
                    return None;
                }
                let mut start = None;
                let mut length = None;
                for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
                    match key.to_ascii_lowercase().as_str() {
                        "runtimeticks" => start = value.parse().ok(),
                        "actualsegmentlengthticks" => length = value.parse().ok(),
                        _ => {}
                    }
                }
                times.push((start?, length?));
                segments.push_str(&format!("#EXTINF:{},\n{index}.ts\n", duration.take()?));
            }
        }
        None
    }

    fn segment(&self, base: &Url, file: &str) -> Option<Url> {
        let index = file.strip_suffix(".ts")?.parse::<usize>().ok()?;
        let (start, length) = self.times.get(index)?;
        let mut url = base.join(&format!("hls1/main/{index}.ts")).ok()?;
        url.set_query(base.query());
        url.query_pairs_mut()
            .append_pair("runtimeTicks", &start.to_string())
            .append_pair("actualSegmentLengthTicks", &length.to_string());
        Some(url)
    }
}

pub async fn start_sdr_proxy(
    client: reqwest::Client,
    origin: PlaybackOrigin,
) -> Result<ProxySession, ProxyError> {
    let mut response = client
        .get(origin.url.clone())
        .headers(origin.headers.clone())
        .send()
        .await
        .map_err(ProxyError::Upstream)?;
    if !response.status().is_success() {
        return Err(ProxyError::InvalidPlaylist);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(ProxyError::Upstream)? {
        if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err(ProxyError::InvalidPlaylist);
        }
        bytes.extend_from_slice(&chunk);
    }
    let playlist = std::str::from_utf8(&bytes)
        .ok()
        .and_then(Playlist::parse)
        .ok_or(ProxyError::InvalidPlaylist)?;
    start(client, origin, Some(Arc::new(playlist))).await
}

pub async fn start_proxy(
    client: reqwest::Client,
    origin: PlaybackOrigin,
) -> Result<ProxySession, ProxyError> {
    start(client, origin, None).await
}

async fn start(
    client: reqwest::Client,
    origin: PlaybackOrigin,
    playlist: Option<Arc<Playlist>>,
) -> Result<ProxySession, ProxyError> {
    let suffix = if playlist.is_some() { "/main.m3u8" } else { "" };
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .map_err(ProxyError::Listener)?;
    let address = listener.local_addr().map_err(ProxyError::Listener)?;
    let secret_path: Arc<str> = format!("/play/{}", random_hex_256()?).into();
    let cancel = CancellationToken::new();
    let health = StreamHealth::default();
    let state = ProxyState {
        health: health.clone(),
        client,
        origin,
        secret_path: secret_path.clone(),
        cancel: cancel.clone(),
        upstream_limit: Arc::new(Semaphore::new(MAX_ACTIVE_UPSTREAM_STREAMS)),
        playlist,
    };
    let accept_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            let accepted = tokio::select! {
                _ = accept_cancel.cancelled() => break,
                accepted = listener.accept() => accepted,
                Some(_) = connections.join_next(), if !connections.is_empty() => continue,
            };
            let Ok((stream, peer)) = accepted else { break };
            if !peer.ip().is_loopback() {
                continue;
            }
            let connection_state = state.clone();
            connections.spawn(async move {
                let service =
                    service_fn(move |request| handle_request(request, connection_state.clone()));
                let _ = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    });

    let local_url = Url::parse(&format!("http://{address}{secret_path}{suffix}"))
        .expect("loopback proxy URL is valid");
    Ok(ProxySession {
        health,
        local_url,
        cancel,
        task,
    })
}

async fn handle_request(
    request: Request<Incoming>,
    mut state: ProxyState,
) -> Result<Response<ProxyBody>, Infallible> {
    if state.cancel.is_cancelled() {
        return Ok(text_response(StatusCode::GONE, "playback session ended"));
    }
    if request.method() != Method::GET && request.method() != Method::HEAD {
        return Ok(text_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "method not allowed",
        ));
    }

    if let Some(playlist) = &state.playlist {
        let Some(file) = request
            .uri()
            .path()
            .strip_prefix(state.secret_path.as_ref())
            .and_then(|path| path.strip_prefix('/'))
        else {
            return Ok(text_response(StatusCode::NOT_FOUND, "not found"));
        };
        if file == "main.m3u8" {
            let body = if request.method() == Method::HEAD {
                empty_body()
            } else {
                Full::new(playlist.body.clone())
                    .map_err(|never| -> BoxError { match never {} })
                    .boxed_unsync()
            };
            return Ok(Response::builder()
                .header(CONTENT_TYPE, "application/vnd.apple.mpegurl")
                .header(CONTENT_LENGTH, playlist.body.len())
                .body(body)
                .expect("valid playlist response"));
        }
        let Some(url) = playlist.segment(&state.origin.url, file) else {
            return Ok(text_response(StatusCode::NOT_FOUND, "not found"));
        };
        state.origin.url = url;
    } else if request.uri().path() != state.secret_path.as_ref() {
        return Ok(text_response(StatusCode::NOT_FOUND, "not found"));
    }
    let permit = tokio::select! {
        _ = state.cancel.cancelled() => {
            return Ok(text_response(StatusCode::GONE, "playback session ended"));
        }
        permit = state.upstream_limit.clone().acquire_owned() => {
            match permit {
                Ok(permit) => permit,
                Err(_) => return Ok(text_response(StatusCode::GONE, "playback session ended")),
            }
        }
    };

    match fetch_upstream(request.method(), request.headers(), &state, permit).await {
        Ok(response) => Ok(response),
        Err(error) => {
            state.health.record(None);
            tracing::warn!(error = %error, "playback proxy request rejected");
            let status = match error {
                ProxyError::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
                ProxyError::InvalidRedirect
                | ProxyError::CrossOriginRedirect
                | ProxyError::HttpsDowngrade
                | ProxyError::TooManyRedirects => StatusCode::BAD_GATEWAY,
                ProxyError::Cancelled => StatusCode::GONE,
                _ => StatusCode::BAD_GATEWAY,
            };
            Ok(text_response(status, "upstream playback request failed"))
        }
    }
}

async fn fetch_upstream(
    method: &Method,
    incoming_headers: &HeaderMap,
    state: &ProxyState,
    permit: OwnedSemaphorePermit,
) -> Result<Response<ProxyBody>, ProxyError> {
    let method = reqwest::Method::from_bytes(method.as_str().as_bytes())
        .map_err(|_| ProxyError::MethodNotAllowed)?;
    let mut url = state.origin.url.clone();

    for redirect_count in 0..=MAX_REDIRECTS {
        let mut builder = state.client.request(method.clone(), url.clone());
        for (name, value) in &state.origin.headers {
            builder = builder.header(name, value);
        }
        for name in FORWARDED_REQUEST_HEADERS {
            if let Some(value) = incoming_headers.get(name) {
                builder = builder.header(name, value);
            }
        }

        let response = tokio::select! {
            _ = state.cancel.cancelled() => return Err(ProxyError::Cancelled),
            response = builder.send() => response.map_err(ProxyError::Upstream)?,
        };
        if response.status().is_redirection() {
            if redirect_count == MAX_REDIRECTS {
                return Err(ProxyError::TooManyRedirects);
            }
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or(ProxyError::InvalidRedirect)?;
            let next = url
                .join(location)
                .map_err(|_| ProxyError::InvalidRedirect)?;
            validate_redirect(&state.origin.url, &next)?;
            url = next;
            continue;
        }

        let status =
            StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        if !status.is_success() {
            state.health.record(Some(status));
        }
        let mut result = Response::builder().status(status);
        for name in FORWARDED_RESPONSE_HEADERS {
            if let Some(value) = response.headers().get(name) {
                result = result.header(name, value);
            }
        }

        if method == reqwest::Method::HEAD {
            return Ok(result.body(empty_body()).expect("valid proxy response"));
        }

        let cancel = state.cancel.clone();
        let health = state.health.clone();
        let stream = response
            .bytes_stream()
            .inspect_err(move |_| health.record(None))
            .take_until(cancel.cancelled_owned())
            .map(move |item| {
                let _permit = &permit;
                item
            })
            .map_ok(Frame::data)
            .map_err(|error| -> BoxError { Box::new(error) });
        let body = BodyExt::boxed_unsync(StreamBody::new(stream));
        return Ok(result.body(body).expect("valid proxy response"));
    }

    Err(ProxyError::TooManyRedirects)
}

fn validate_redirect(origin: &Url, next: &Url) -> Result<(), ProxyError> {
    if origin.scheme() == "https" && next.scheme() != "https" {
        return Err(ProxyError::HttpsDowngrade);
    }
    if canonical_origin(origin) != canonical_origin(next) {
        return Err(ProxyError::CrossOriginRedirect);
    }
    Ok(())
}

fn canonical_origin(url: &Url) -> (String, String, Option<u16>) {
    (
        url.scheme().to_ascii_lowercase(),
        url.host_str().unwrap_or_default().to_ascii_lowercase(),
        url.port_or_known_default(),
    )
}

fn random_hex_256() -> Result<String, ProxyError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(ProxyError::Random)?;
    let mut result = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(result, "{byte:02x}");
    }
    Ok(result)
}

fn empty_body() -> ProxyBody {
    Empty::<Bytes>::new()
        .map_err(|never| -> BoxError { match never {} })
        .boxed_unsync()
}

fn text_response(status: StatusCode, message: &'static str) -> Response<ProxyBody> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(
            Full::new(Bytes::from_static(message.as_bytes()))
                .map_err(|never| -> BoxError { match never {} })
                .boxed_unsync(),
        )
        .expect("valid text response")
}

/// Builds one client for one playback origin.
pub fn strict_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(30))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::AUTHORIZATION;

    #[test]
    fn a_proxy_retains_the_original_failure_across_local_retries() {
        use crate::services::color::Failure;
        let health = StreamHealth::default();
        let observer = health.clone();
        assert_eq!(observer.failure(), None);
        health.record(Some(StatusCode::FORBIDDEN));
        health.record(None);
        assert_eq!(observer.failure(), Some(Failure::Http(403)));
        let next = StreamHealth::default();
        next.record(None);
        assert_eq!(next.failure(), Some(Failure::Network));
    }

    #[test]
    fn hls_proxy_only_passes_numeric_segments_and_rebuilds_origin_urls() {
        let vod = "#EXTM3U\n#EXTINF:4.5,fixture\nhls1/main/0.ts?api_key=fixture&runtimeTicks=0&actualSegmentLengthTicks=45000000\n#EXT-X-ENDLIST\n";
        let playlist = Playlist::parse(vod).unwrap();
        let body = std::str::from_utf8(&playlist.body).unwrap();
        assert!(!body.contains("fixture"));
        assert!(body.contains("#EXTINF:4.5,\n0.ts\n"));
        let base =
            Url::parse("https://example.test/videos/item/main.m3u8?VideoCodec=h264").unwrap();
        assert_eq!(
            playlist.segment(&base, "0.ts").unwrap().as_str(),
            "https://example.test/videos/item/hls1/main/0.ts?VideoCodec=h264&runtimeTicks=0&actualSegmentLengthTicks=45000000"
        );
        assert!(playlist.segment(&base, "1.ts").is_none());
        for malformed in [
            vod.replace("hls1", "https://other.test/hls1"),
            vod.replace("4.5", "NaN"),
            vod.replace("0.ts", "1.ts"),
            vod.replace("#EXT-X-ENDLIST", ""),
            vod.replace("#EXTINF", "#EXT-X-KEY:METHOD=AES-128\n#EXTINF"),
        ] {
            assert!(Playlist::parse(&malformed).is_none());
        }
    }

    async fn test_upstream() -> (SocketAddr, JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let service = service_fn(|request: Request<Incoming>| async move {
                        let authorized = request.headers().get(AUTHORIZATION)
                            == Some(&hyper::header::HeaderValue::from_static(
                                "MediaBrowser token",
                            ));
                        if !authorized {
                            return Ok::<_, Infallible>(
                                Response::builder()
                                    .status(StatusCode::UNAUTHORIZED)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            );
                        }
                        if request.uri().path() == "/redirect" {
                            return Ok(Response::builder()
                                .status(StatusCode::FOUND)
                                .header(LOCATION, "/media")
                                .body(Full::new(Bytes::new()))
                                .unwrap());
                        }
                        let range = request.headers().get(RANGE).and_then(|v| v.to_str().ok());
                        let (status, bytes, content_range) = match range {
                            Some("bytes=2-5") => (
                                StatusCode::PARTIAL_CONTENT,
                                Bytes::from_static(b"2345"),
                                Some("bytes 2-5/10"),
                            ),
                            _ => (StatusCode::OK, Bytes::from_static(b"0123456789"), None),
                        };
                        let mut response = Response::builder()
                            .status(status)
                            .header(ACCEPT_RANGES, "bytes")
                            .header(CONTENT_LENGTH, bytes.len().to_string());
                        if let Some(value) = content_range {
                            response = response.header(CONTENT_RANGE, value);
                        }
                        Ok(response.body(Full::new(bytes)).unwrap())
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        (address, task)
    }

    fn origin(address: SocketAddr, path: &str) -> PlaybackOrigin {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            reqwest::header::HeaderValue::from_static("MediaBrowser token"),
        );
        PlaybackOrigin {
            url: Url::parse(&format!("http://{address}{path}")).unwrap(),
            headers,
        }
    }

    #[tokio::test]
    async fn proxies_ranges_without_exposing_credentials() {
        let (address, upstream) = test_upstream().await;
        let proxy = start_proxy(strict_client().unwrap(), origin(address, "/media"))
            .await
            .unwrap();
        assert!(!proxy.local_url().as_str().contains("token"));

        let response = reqwest::Client::new()
            .get(proxy.local_url().clone())
            .header(RANGE, "bytes=2-5")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.headers().get(CONTENT_RANGE).unwrap(),
            "bytes 2-5/10"
        );
        assert_eq!(response.bytes().await.unwrap(), Bytes::from_static(b"2345"));

        proxy.shutdown().await;
        upstream.abort();
    }

    #[tokio::test]
    async fn proxies_head_without_a_response_body() {
        let (address, upstream) = test_upstream().await;
        let proxy = start_proxy(strict_client().unwrap(), origin(address, "/media"))
            .await
            .unwrap();

        let response = reqwest::Client::new()
            .head(proxy.local_url().clone())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get(CONTENT_LENGTH).unwrap(), "10");
        assert!(response.bytes().await.unwrap().is_empty());

        proxy.shutdown().await;
        upstream.abort();
    }

    #[tokio::test]
    async fn shutdown_aborts_a_connection_waiting_for_upstream_headers() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_sender, accepted_receiver) = tokio::sync::oneshot::channel();
        let upstream = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            let _ = accepted_sender.send(());
            std::future::pending::<()>().await;
        });
        let proxy = start_proxy(strict_client().unwrap(), origin(address, "/media"))
            .await
            .unwrap();
        let local_url = proxy.local_url().clone();
        let request =
            tokio::spawn(async move { reqwest::Client::new().get(local_url).send().await });

        tokio::time::timeout(std::time::Duration::from_secs(1), accepted_receiver)
            .await
            .expect("proxy should connect to the upstream")
            .expect("upstream should report the accepted connection");
        tokio::time::timeout(std::time::Duration::from_secs(1), proxy.shutdown())
            .await
            .expect("proxy shutdown should not wait for upstream headers");
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), request)
            .await
            .expect("local request should finish after proxy shutdown")
            .expect("request task should not panic");
        assert!(result.is_err());
        upstream.abort();
    }

    #[tokio::test]
    async fn follows_only_same_origin_redirects() {
        let (address, upstream) = test_upstream().await;
        let proxy = start_proxy(strict_client().unwrap(), origin(address, "/redirect"))
            .await
            .unwrap();
        let response = reqwest::Client::new()
            .get(proxy.local_url().clone())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.bytes().await.unwrap(),
            Bytes::from_static(b"0123456789")
        );
        proxy.shutdown().await;
        upstream.abort();
    }

    #[test]
    fn rejects_cross_origin_and_https_downgrade_redirects() {
        let origin = Url::parse("https://jellyfin.example:443/media").unwrap();
        let downgrade = Url::parse("http://jellyfin.example/media").unwrap();
        let cross_origin = Url::parse("https://cdn.example/media").unwrap();
        assert!(matches!(
            validate_redirect(&origin, &downgrade),
            Err(ProxyError::HttpsDowngrade)
        ));
        assert!(matches!(
            validate_redirect(&origin, &cross_origin),
            Err(ProxyError::CrossOriginRedirect)
        ));
    }
}
