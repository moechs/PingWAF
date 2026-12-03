// Copyright 2024-2025 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use pingap_core::{Ctx, ForwardedHeadersMode, convert_header_value};
use pingora::http::RequestHeader;
use pingora::proxy::Session;

/// Returns true when the header value may contain a `$…` / `:…` substitution.
#[inline]
fn is_dynamic_header_value(value: &http::HeaderValue) -> bool {
    let buf = value.as_bytes();
    !buf.is_empty() && (buf[0] == b'$' || buf[0] == b':')
}

/// Sets or appends proxy-related headers before forwarding request
/// Handles both default reverse proxy headers and custom configured headers
#[inline]
pub fn set_append_proxy_headers(
    session: &Session,
    ctx: &Ctx,
    header: &mut RequestHeader,
) {
    if let Some(location) = &ctx.upstream.location_instance {
        let standard = location.standard_proxy_headers();
        if location.forwarded_headers() == Some(ForwardedHeadersMode::Off) {
            // The site asked for no client-identity headers: remove the ones
            // the client sent instead of passing a spoofable value through.
            for name in [
                "x-forwarded-for",
                "x-real-ip",
                "forwarded",
                "x-forwarded-proto",
                "x-forwarded-host",
                "x-forwarded-port",
            ] {
                header.remove_header(name);
            }
        } else if standard {
            header.remove_header("forwarded");
        }
        if let Some(headers) = location.headers() {
            for (k, v, append) in headers {
                // Static values skip convert_header_value entirely (common for
                // proxy_set_headers / proxy_add_headers without `$` substitutions).
                let value = if is_dynamic_header_value(v) {
                    match convert_header_value(v, session, ctx) {
                        Some(value) => value,
                        None if location.standard_proxy_headers()
                            && (v
                                .as_bytes()
                                .starts_with(b"$proxy_client_")
                                || v.as_bytes() == b"$proxy_request_host"
                                || k == "x-forwarded-port") =>
                        {
                            header.remove_header(k);
                            continue;
                        },
                        None => v.clone(),
                    }
                } else {
                    v.clone()
                };
                if *append {
                    let _ = header.append_header(k, value);
                } else {
                    let _ = header.insert_header(k, value);
                }
            }
        }
    }
    // `upstream_host` is the explicit knob for "which virtual host the
    // origin sees"; it wins over any Host entry in the proxy headers above
    // so the effective value is unambiguous. Applied outside the headers
    // block: a location that only sets upstream_host has no proxy headers,
    // and the override used to be skipped in exactly that case
    // (2026-10-19 review).
    if let Some(location) = &ctx.upstream.location_instance
        && let Some(host) = location.upstream_host()
    {
        let _ = header.insert_header(http::header::HOST, host.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::set_append_proxy_headers;
    use pingap_config::LocationConf;
    use pingap_core::{Ctx, ForwardedHeadersMode};
    use pingap_location::Location;
    use pingora::{http::RequestHeader, proxy::Session};
    use pretty_assertions::assert_eq;
    use std::sync::Arc;
    use tokio_test::io::Builder;

    async fn new_session() -> Session {
        let headers = [
            "Host: github.com",
            "Referer: https://github.com/",
            "User-Agent: pingap/0.1.1",
            "Cookie: deviceId=abc",
            "Accept: application/json",
            "X-Uuid: 138q71",
            "X-Forwarded-For: 1.1.1.1, 192.168.1.2",
        ]
        .join("\r\n");
        let input_header =
            format!("GET /vicanso/pingap?key=1 HTTP/1.1\r\n{headers}\r\n\r\n");
        let mock_io = Builder::new().read(input_header.as_bytes()).build();
        let mut session = Session::new_h1(Box::new(mock_io));
        session.read_request().await.unwrap();
        session
    }

    /// `replace` drops the inbound chain: the origin gets the client IP this
    /// proxy resolved, not the hops the client claimed.
    #[tokio::test]
    async fn test_forwarded_headers_replace() {
        let session = new_session().await;
        let mut ctx = Ctx::default();
        ctx.conn.remote_addr = Some("192.168.1.3".to_string());
        let mut header = RequestHeader::build("GET", b"/", None).unwrap();
        header.append_header("x-forwarded-for", "1.1.1.1").unwrap();
        header.append_header("forwarded", "for=1.1.1.1").unwrap();
        let location = Arc::new(
            Location::new(
                "test",
                &LocationConf {
                    forwarded_headers: Some(ForwardedHeadersMode::Replace),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        ctx.upstream.location_instance = Some(location);
        set_append_proxy_headers(&session, &ctx, &mut header);
        assert_eq!(1, header.headers.get_all("x-forwarded-for").iter().count());
        assert_eq!(
            "192.168.1.3",
            header
                .headers
                .get("x-forwarded-for")
                .unwrap()
                .to_str()
                .unwrap()
        );
        assert!(header.headers.get("forwarded").is_none());
    }

    /// `off` must remove the client's headers, not merely stop adding ours:
    /// passing a spoofable XFF through is the defect this mode closes.
    #[tokio::test]
    async fn test_forwarded_headers_off_strips_inbound() {
        let session = new_session().await;
        let mut ctx = Ctx::default();
        ctx.conn.remote_addr = Some("192.168.1.3".to_string());
        let mut header = RequestHeader::build("GET", b"/", None).unwrap();
        header.append_header("x-forwarded-for", "1.1.1.1").unwrap();
        header.append_header("x-real-ip", "1.1.1.1").unwrap();
        header.append_header("forwarded", "for=1.1.1.1").unwrap();
        header.append_header("x-forwarded-proto", "https").unwrap();
        let location = Arc::new(
            Location::new(
                "test",
                &LocationConf {
                    forwarded_headers: Some(ForwardedHeadersMode::Off),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        ctx.upstream.location_instance = Some(location);
        set_append_proxy_headers(&session, &ctx, &mut header);
        for name in [
            "x-forwarded-for",
            "x-real-ip",
            "forwarded",
            "x-forwarded-proto",
        ] {
            assert!(
                header.headers.get(name).is_none(),
                "{name} must be stripped in off mode"
            );
        }
    }

    /// `append` replaces an untrusted client-supplied chain with the peer
    /// instead of passing the claimed hops through.
    #[tokio::test]
    async fn test_forwarded_headers_append_drops_untrusted_prefix() {
        let session = new_session().await;
        let mut ctx = Ctx::default();
        ctx.conn.remote_addr = Some("192.168.1.3".to_string());
        let mut header = RequestHeader::build("GET", b"/", None).unwrap();
        header.append_header("x-forwarded-for", "1.1.1.1").unwrap();
        let location = Arc::new(
            Location::new(
                "test",
                &LocationConf {
                    forwarded_headers: Some(ForwardedHeadersMode::Append),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        ctx.upstream.location_instance = Some(location);
        set_append_proxy_headers(&session, &ctx, &mut header);
        assert_eq!(
            "192.168.1.3",
            header
                .headers
                .get("x-forwarded-for")
                .unwrap()
                .to_str()
                .unwrap()
        );
    }

    #[tokio::test]
    async fn test_set_append_proxy_headers() {
        let session = new_session().await;
        let mut ctx = Ctx::default();
        ctx.conn.remote_addr = Some("192.168.1.3".to_string());
        ctx.conn.server_port = Some(8080);
        let mut header = RequestHeader::build("GET", b"/", None).unwrap();
        let location = Arc::new(
            Location::new(
                "test",
                &LocationConf {
                    enable_reverse_proxy_headers: Some(true),
                    proxy_add_headers: Some(vec![
                        "x-server:123".to_string(),
                        "x-server:456".to_string(),
                    ]),
                    proxy_set_headers: Some(vec!["x-trace-id:ab".to_string()]),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        ctx.upstream.location_instance = Some(location);
        header
            .append_header("x-forwarded-for", "192.0.2.9")
            .unwrap();
        header
            .append_header("x-forwarded-for", "192.0.2.10")
            .unwrap();
        header.append_header("forwarded", "for=192.0.2.9").unwrap();
        set_append_proxy_headers(&session, &ctx, &mut header);
        assert_eq!(1, header.headers.get_all("x-forwarded-for").iter().count());
        assert!(header.headers.get("forwarded").is_none());

        assert_eq!(
            "192.168.1.3",
            header.headers.get("x-real-ip").unwrap().to_str().unwrap()
        );
        assert_eq!(
            "192.168.1.3",
            header
                .headers
                .get("x-forwarded-for")
                .unwrap()
                .to_str()
                .unwrap()
        );
        assert_eq!(
            "http",
            header
                .headers
                .get("x-forwarded-proto")
                .unwrap()
                .to_str()
                .unwrap()
        );
        assert_eq!(
            "github.com",
            header
                .headers
                .get("x-forwarded-host")
                .unwrap()
                .to_str()
                .unwrap()
        );
        assert_eq!(
            "8080",
            header
                .headers
                .get("x-forwarded-port")
                .unwrap()
                .to_str()
                .unwrap()
        );

        assert_eq!(
            "123,456",
            header
                .headers
                .get_all("x-server")
                .iter()
                .map(|v| v.to_str().unwrap())
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(
            "ab",
            header.headers.get("x-trace-id").unwrap().to_str().unwrap()
        );
    }
}
