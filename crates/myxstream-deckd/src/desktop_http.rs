//! Website background HTTP/HTTPS client.
//!
//! It admits an authored host, returns every HTTP status, and reads at most 64 KiB of
//! body inside the provider's five-second call limit. The completion log records
//! the origin and a request-target fingerprint.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv6Addr, TcpStream, ToSocketAddrs as _};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use data_encoding::BASE64;
use myxstream_core::values::Digest;
use ureq::{
    Agent, Proxy, ProxyProtocol,
    http::Uri,
    tls::{Certificate, RootCerts, TlsConfig, TlsProvider},
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
};

const TIMEOUT: Duration = Duration::from_secs(4);
const OUTER_TIMEOUT: Duration = Duration::from_millis(4_500);
const MAX_BODY: u64 = 64 * 1024;
const MAX_HEADERS: usize = 64 * 1024;
const FAILURE: &str = "The web request failed";

#[async_trait]
pub(crate) trait HttpGet: Send + Sync + fmt::Debug {
    async fn status(
        &self,
        url: &str,
        method: HttpMethod,
        content_type: &str,
        body: &str,
    ) -> Result<u16, HttpFailure>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// The bounded connection or response failure retained for the completion log.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("The web request failed")]
pub(crate) struct HttpFailure {
    status: Option<u16>,
    cause: TransportCause,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TransportCause {
    Dns,
    Tls,
    Timeout,
    Refused,
    Other,
}

impl TransportCause {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::Tls => "tls",
            Self::Timeout => "timeout",
            Self::Refused => "refused",
            Self::Other => "other",
        }
    }
}

impl From<TransportCause> for HttpFailure {
    fn from(cause: TransportCause) -> Self {
        Self {
            status: None,
            cause,
        }
    }
}

impl From<io::Error> for HttpFailure {
    fn from(error: io::Error) -> Self {
        if let Some(source) = error.get_ref()
            && let Some(error) = source.downcast_ref::<ureq::Error>()
        {
            return from_ureq(error);
        }
        io_cause(&error).into()
    }
}

fn io_cause(error: &io::Error) -> TransportCause {
    if let Some(source) = error.get_ref()
        && source.is::<rustls::Error>()
    {
        return TransportCause::Tls;
    }
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => TransportCause::Timeout,
        io::ErrorKind::ConnectionRefused => TransportCause::Refused,
        _ => TransportCause::Other,
    }
}

fn from_ureq(error: &ureq::Error) -> HttpFailure {
    match error {
        ureq::Error::HostNotFound => TransportCause::Dns,
        ureq::Error::Tls(_) | ureq::Error::TlsRequired | ureq::Error::Rustls(_) => {
            TransportCause::Tls
        }
        ureq::Error::Timeout(_) => TransportCause::Timeout,
        ureq::Error::Io(error) => io_cause(error),
        _ => TransportCause::Other,
    }
    .into()
}

impl HttpFailure {
    fn after_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }
}

/// Use the same parser for admission, transport and the log. Check its
/// authority against the authored one, since the URI grammar permits user-info
/// and cannot distinguish a malformed port from a missing port.
pub(crate) fn website_uri(url: &str) -> Option<Uri> {
    let (authored_scheme, rest) = url.split_once("://")?;
    let authored_authority = rest.split(['/', '?', '#']).next()?;
    let uri: Uri = url.parse().ok()?;
    let scheme = uri.scheme_str()?;
    let authority = uri.authority()?.as_str();
    let host = uri.host()?;
    if !matches!(scheme, "http" | "https")
        || !scheme.eq_ignore_ascii_case(authored_scheme)
        || authority != authored_authority
        || authority.contains('@')
        || host.is_empty()
    {
        return None;
    }
    if let Some(ipv6) = host.strip_prefix('[') {
        ipv6.strip_suffix(']')?.parse::<Ipv6Addr>().ok()?;
    }
    let suffix = authority.strip_prefix(host)?;
    if !suffix.is_empty() {
        let port = suffix.strip_prefix(':')?;
        if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        uri.port_u16()?;
    }
    Some(uri)
}

fn request_target(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |target| target.as_str())
}

fn log_completion(
    uri: Option<&Uri>,
    method: HttpMethod,
    result: Result<u16, HttpFailure>,
    elapsed: Duration,
) {
    const UNKNOWN: &str = "-";
    let (scheme, host, port, target) = if let Some(uri) = uri {
        let scheme = uri.scheme_str().unwrap_or(UNKNOWN);
        let host = uri.host().unwrap_or(UNKNOWN);
        let port = uri
            .port_u16()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let digest = Digest::of(request_target(uri).as_bytes());
        (
            scheme,
            host,
            port.to_string(),
            digest.as_str().get(..16).unwrap_or(UNKNOWN).to_owned(),
        )
    } else {
        (UNKNOWN, UNKNOWN, UNKNOWN.to_owned(), UNKNOWN.to_owned())
    };
    let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let method = method.as_str();
    match result {
        Ok(status @ 400..=599) => tracing::warn!(
            method, scheme, host, port = %port, target = %target, status,
            outcome = "http_error", elapsed_ms, "Website request completed"
        ),
        Ok(status) => tracing::info!(
            method, scheme, host, port = %port, target = %target, status,
            outcome = "ok", elapsed_ms, "Website request completed"
        ),
        Err(error) => tracing::warn!(
            method, scheme, host, port = %port, target = %target, status = error.status,
            outcome = "no_reply", cause = error.cause.as_str(), reason = FAILURE,
            elapsed_ms, "Website request completed"
        ),
    }
}

/// Preserve ureq's bounded resolver and classify errors at the lookup
/// boundary, where they can be distinguished from socket errors.
#[derive(Debug, Default)]
struct WebsiteResolver(DefaultResolver);

impl Resolver for WebsiteResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        self.0
            .resolve(uri, config, timeout)
            .map_err(|error| match error {
                ureq::Error::Io(_) => ureq::Error::HostNotFound,
                other => other,
            })
    }
}

#[derive(Clone)]
pub(crate) struct UreqHttpGet(Arc<Inner>);

impl fmt::Debug for UreqHttpGet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UreqHttpGet")
            .field("proxy", &self.0.environment.has_proxy())
            .finish_non_exhaustive()
    }
}

struct Inner {
    environment: ProxyEnvironment,
    /// One certificate list shared by both agents (ureq's `RootCerts` is
    /// an `Arc`), loaded on the first request that needs TLS.
    roots: OnceLock<RootCerts>,
    direct: OnceLock<Agent>,
    https_proxy: OnceLock<Agent>,
    timeout: Duration,
}

impl UreqHttpGet {
    #[must_use]
    pub(crate) fn from_process_environment() -> Self {
        let variables = std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .collect::<Vec<_>>();
        Self::new(ProxyEnvironment::from_vars(
            variables
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        ))
    }

    #[must_use]
    fn new(environment: ProxyEnvironment) -> Self {
        Self::with_duration(environment, TIMEOUT)
    }

    fn with_duration(environment: ProxyEnvironment, timeout: Duration) -> Self {
        Self(Arc::new(Inner {
            environment,
            roots: OnceLock::new(),
            direct: OnceLock::new(),
            https_proxy: OnceLock::new(),
            timeout,
        }))
    }
}

#[async_trait]
impl HttpGet for UreqHttpGet {
    async fn status(
        &self,
        url: &str,
        method: HttpMethod,
        content_type: &str,
        body: &str,
    ) -> Result<u16, HttpFailure> {
        let inner = Arc::clone(&self.0); // clone: the bounded blocking worker owns the client state.
        let uri = website_uri(url);
        let started = Instant::now();
        // clone: the worker retains the request's dispatcher after the waiter ends.
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let content_type = content_type.to_owned();
        let body = body.to_owned();
        tokio::time::timeout(
            OUTER_TIMEOUT,
            tokio::task::spawn_blocking(move || {
                // ureq's trace output can include request URLs and headers.
                // Only the application completion event leaves this seam.
                let result = tracing::dispatcher::with_default(&tracing::Dispatch::none(), || {
                    let uri = uri.as_ref().ok_or(TransportCause::Other)?;
                    inner.request(uri, method, &content_type, &body)
                });
                tracing::dispatcher::with_default(&dispatch, || {
                    log_completion(uri.as_ref(), method, result, started.elapsed());
                });
                result
            }),
        )
        .await
        .map_err(|_| TransportCause::Timeout)?
        .map_err(|_| TransportCause::Other)?
    }
}

impl Inner {
    fn request(
        &self,
        uri: &Uri,
        method: HttpMethod,
        content_type: &str,
        body: &str,
    ) -> Result<u16, HttpFailure> {
        let scheme = uri.scheme_str().ok_or(TransportCause::Other)?;
        let host = uri.host().ok_or(TransportCause::Other)?;
        let host = host
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(host);
        let route = self.environment.route(scheme, host);
        if scheme.eq_ignore_ascii_case("http")
            && let Route::Tunnel(tunnel) = &route
        {
            // An HTTP origin goes to its proxy as an
            // absolute-form GET, never through a CONNECT tunnel.
            return proxy_http_request(tunnel, uri, method, content_type, body, self.timeout);
        }
        let roots = self.roots.get_or_init(system_roots);
        let agent = match route {
            Route::Direct => self.direct.get_or_init(|| agent(roots, None, self.timeout)),
            Route::Tunnel(tunnel) => {
                let proxy = proxy(&tunnel).ok_or(TransportCause::Other)?;
                self.https_proxy
                    .get_or_init(|| agent(roots, Some(proxy), self.timeout))
            }
            Route::Unusable => return Err(TransportCause::Other.into()),
        };
        // clone: ureq owns the request URI; keep it for the completion event.
        let uri = uri.clone();
        let mut response = match method {
            HttpMethod::Get => agent.get(uri).call(),
            HttpMethod::Post => agent
                .post(uri)
                .header("Content-Type", content_type)
                .send(body.as_bytes()),
        }
        .map_err(|error| from_ureq(&error))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Ok(status);
        }
        io::copy(
            &mut response.body_mut().as_reader().take(MAX_BODY),
            &mut io::sink(),
        )
        .map_err(|error| HttpFailure::from(error).after_status(status))?;
        Ok(status)
    }
}

fn agent(roots: &RootCerts, proxy: Option<Proxy>, timeout: Duration) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(roots.clone()) // clone: an `Arc` handle, so every agent shares one certificate list.
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let config = Agent::config_builder()
        .https_only(false)
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent("myXstream")
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .proxy(proxy)
        .build();
    Agent::with_parts(
        config,
        DefaultConnector::default(),
        WebsiteResolver::default(),
    )
}

fn proxy_http_request(
    proxy: &Tunnel,
    uri: &Uri,
    method: HttpMethod,
    content_type: &str,
    body: &str,
    timeout: Duration,
) -> Result<u16, HttpFailure> {
    let authority = uri.authority().ok_or(TransportCause::Other)?;
    let target = request_target(uri);
    let addresses = (proxy.host.as_str(), proxy.port)
        .to_socket_addrs()
        .map_err(|_| TransportCause::Dns)?
        .collect::<Vec<_>>();
    let mut stream = TcpStream::connect(addresses.as_slice())?;
    stream
        .set_read_timeout(Some(timeout))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))?;
    let authorization = proxy.credentials.as_ref().map(|(user, password)| {
        format!(
            "Proxy-Authorization: Basic {}\r\n",
            BASE64.encode(format!("{user}:{password}").as_bytes())
        )
    });
    let entity_headers = if method == HttpMethod::Post {
        format!(
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n",
            body.len()
        )
    } else {
        String::new()
    };
    write!(
        stream,
        "{} http://{authority}{target} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: myXstream\r\nConnection: close\r\n{}{entity_headers}\r\n",
        method.as_str(),
        authorization.as_deref().unwrap_or_default()
    )?;
    if method == HttpMethod::Post {
        stream.write_all(body.as_bytes())?;
    }

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut header_bytes = reader.read_line(&mut line)?;
    if header_bytes == 0 || header_bytes > MAX_HEADERS {
        return Err(TransportCause::Other.into());
    }
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (100..=599).contains(value))
        .ok_or(TransportCause::Other)?;
    let mut content_length = None;
    loop {
        line.clear();
        let count = reader
            .read_line(&mut line)
            .map_err(|error| HttpFailure::from(error).after_status(status))?;
        let incomplete = || HttpFailure::from(TransportCause::Other).after_status(status);
        header_bytes = header_bytes.checked_add(count).ok_or_else(incomplete)?;
        if count == 0 || header_bytes > MAX_HEADERS {
            return Err(incomplete());
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse::<u64>().ok();
        }
    }
    if !(200..300).contains(&status) {
        return Ok(status);
    }
    let limit = if (100..200).contains(&status) || matches!(status, 204 | 304) {
        0
    } else {
        content_length.unwrap_or(MAX_BODY).min(MAX_BODY)
    };
    io::copy(&mut reader.take(limit), &mut io::sink())
        .map_err(|error| HttpFailure::from(error).after_status(status))?;
    Ok(status)
}

fn system_roots() -> RootCerts {
    RootCerts::from(
        rustls_native_certs::load_native_certs()
            .certs
            .iter()
            .map(|der| Certificate::from_der(der.as_ref()).to_owned()),
    )
}

#[derive(Clone, Default)]
struct ProxyEnvironment {
    values: BTreeMap<String, String>,
}

impl ProxyEnvironment {
    fn from_vars<'a>(variables: impl IntoIterator<Item = (&'a str, &'a str)> + Clone) -> Self {
        let mut values = BTreeMap::new();
        // clone: the second pass gives the exact lowercase variables precedence.
        for (name, value) in variables.clone() {
            if let Some(kind) = name.to_ascii_lowercase().strip_suffix("_proxy")
                && !value.is_empty()
            {
                values.insert(kind.to_owned(), value.to_owned());
            }
        }
        for (name, value) in variables {
            if name.ends_with("_proxy") {
                let kind = name
                    .to_ascii_lowercase()
                    .strip_suffix("_proxy")
                    .unwrap_or_default()
                    .to_owned();
                if value.is_empty() {
                    values.remove(&kind);
                } else {
                    values.insert(kind, value.to_owned());
                }
            }
        }
        Self { values }
    }

    fn has_proxy(&self) -> bool {
        self.values.contains_key("http") || self.values.contains_key("https")
    }

    fn route(&self, scheme: &str, host: &str) -> Route {
        let kind = scheme.to_ascii_lowercase();
        let Some(value) = self.values.get(&kind) else {
            return Route::Direct;
        };
        let Some(authority) = proxy_authority(value) else {
            return Route::Unusable;
        };
        if self.bypasses(host) {
            return Route::Direct;
        }
        parse_tunnel(authority, if kind == "http" { 80 } else { 443 })
            .map_or(Route::Unusable, Route::Tunnel)
    }

    fn bypasses(&self, host: &str) -> bool {
        let Some(no_proxy) = self.values.get("no") else {
            return false;
        };
        if no_proxy == "*" {
            return true;
        }
        let host = host.to_ascii_lowercase();
        no_proxy
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(|part| part.trim_start_matches('.').to_ascii_lowercase())
            .any(|part| host == part || host.ends_with(&format!(".{part}")))
    }
}

enum Route {
    Direct,
    Tunnel(Tunnel),
    Unusable,
}

struct Tunnel {
    host: String,
    port: u16,
    credentials: Option<(String, String)>,
}

fn proxy(tunnel: &Tunnel) -> Option<Proxy> {
    let mut builder = Proxy::builder(ProxyProtocol::Http)
        .host(&tunnel.host)
        .port(tunnel.port);
    if let Some((user, password)) = &tunnel.credentials {
        builder = builder.username(user).password(password);
    }
    builder.build().ok()
}

fn proxy_authority(value: &str) -> Option<&str> {
    if let Some((_, rest)) = value.split_once("://") {
        let authority = rest.split('/').next()?;
        return (!authority.is_empty()).then_some(authority);
    }
    (!value.is_empty()).then_some(value)
}

fn parse_tunnel(authority: &str, default_port: u16) -> Option<Tunnel> {
    let (userinfo, host_port) = authority.rfind('@').map_or((None, authority), |at| {
        (authority.get(..at), authority.get(at + 1..).unwrap_or(""))
    });
    let credentials = userinfo
        .and_then(|value| value.split_once(':'))
        .filter(|(user, password)| !user.is_empty() && !password.is_empty())
        .map(|(user, password)| (unquote(user), unquote(password)));
    if credentials
        .as_ref()
        .is_some_and(|(user, password)| !credential(user, false) || !credential(password, true))
    {
        return None;
    }
    let (host, port) = if let Some(ipv6) = host_port.strip_prefix('[') {
        let (host, suffix) = ipv6.split_once(']')?;
        let port = if suffix.is_empty() {
            default_port
        } else {
            suffix.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (host, port)
    } else if let Some((host, port)) = host_port.rsplit_once(':') {
        (host, port.parse::<u16>().ok()?)
    } else {
        (host_port, default_port)
    };
    if host.is_empty() || port == 0 {
        return None;
    }
    Some(Tunnel {
        host: host.to_owned(),
        port,
        credentials,
    })
}

fn credential(value: &str, password: bool) -> bool {
    value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
            )
            || (password && byte == b':')
    })
}

fn unquote(value: &str) -> String {
    let mut bytes = Vec::new();
    let mut source = value.as_bytes();
    while let Some((&first, rest)) = source.split_first() {
        if first == b'%'
            && let Some(pair) = rest.get(..2)
            && let Ok(hex) = std::str::from_utf8(pair)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            bytes.push(byte);
            source = rest.get(2..).unwrap_or_default();
        } else {
            bytes.push(first);
            source = rest;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod impl_tests;
