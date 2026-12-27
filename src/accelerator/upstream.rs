//! Pure-Rust async HTTP CONNECT and SOCKS5 (RFC 1928 / RFC 1929) upstream proxy dialer.
//!
//! Replaces built-in Akamai domain fronting and DoH resolution: Steam traffic is tunneled through
//! the user-configured upstream proxy (e.g. `http://127.0.0.1:7890` or `socks5://127.0.0.1:7890`)
//! with remote DNS resolution (`ATYP = 0x03` for SOCKS5, hostname authority for HTTP CONNECT).

use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Supported upstream proxy protocol schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UpstreamProxyScheme {
    Http,
    Socks5,
}

impl UpstreamProxyScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Socks5 => "socks5",
        }
    }
}

/// Parsed user-configured upstream proxy endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UpstreamProxy {
    pub scheme: UpstreamProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl UpstreamProxy {
    /// Parses an upstream proxy address such as:
    /// - `http://127.0.0.1:7890`
    /// - `http://user:pass@127.0.0.1:7890`
    /// - `socks5://127.0.0.1:7890` / `socks5h://127.0.0.1:7890`
    /// - `127.0.0.1:7890` (defaults to HTTP CONNECT)
    ///
    /// Returns `Ok(None)` when `raw` is empty/whitespace.
    pub fn parse(raw: &str) -> Result<Option<Self>, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let with_scheme = if trimmed.contains("://") {
            trimmed.to_string()
        } else {
            format!("http://{trimmed}")
        };

        let parsed = url::Url::parse(&with_scheme).map_err(|e| {
            format!("上游代理地址格式无效（示例：http://127.0.0.1:7890 或 socks5://127.0.0.1:7890）：{e}")
        })?;

        let scheme = match parsed.scheme().to_ascii_lowercase().as_str() {
            "http" => UpstreamProxyScheme::Http,
            "socks5" | "socks5h" => UpstreamProxyScheme::Socks5,
            other => {
                return Err(format!(
                    "不支持的代理协议 `{other}`，仅支持 http:// 或 socks5://"
                ));
            }
        };

        let Some(host) = parsed.host_str() else {
            return Err("上游代理缺少主机地址（示例：127.0.0.1:7890）".to_string());
        };
        let host = host.trim_matches(['[', ']']).to_string();
        if host.is_empty() {
            return Err("上游代理主机地址不能为空".to_string());
        }

        let Some(port) = parsed.port() else {
            return Err("上游代理缺少端口号（示例：http://127.0.0.1:7890）".to_string());
        };
        if port == 0 {
            return Err("上游代理端口必须位于 1 - 65535 之间".to_string());
        }

        let username = if parsed.username().is_empty() {
            None
        } else {
            Some(percent_decode_userinfo(parsed.username()))
        };
        let password = parsed.password().map(percent_decode_userinfo);

        Ok(Some(Self {
            scheme,
            host,
            port,
            username,
            password,
        }))
    }

    /// Formats a redacted display string (omitting credentials) for logs and UI status.
    pub fn display_redacted(&self) -> String {
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{}://{host_part}:{}", self.scheme.as_str(), self.port)
    }

    /// Formats a proxy URL compatible with `ureq::Proxy::new`.
    pub fn ureq_proxy_url(&self) -> String {
        let scheme = match self.scheme {
            UpstreamProxyScheme::Http => "http",
            UpstreamProxyScheme::Socks5 => "socks5h",
        };
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match (&self.username, &self.password) {
            (Some(u), Some(p)) => format!(
                "{scheme}://{}:{}@{host_part}:{}",
                percent_encode_userinfo(u),
                percent_encode_userinfo(p),
                self.port
            ),
            (Some(u), None) => format!(
                "{scheme}://{}@{host_part}:{}",
                percent_encode_userinfo(u),
                self.port
            ),
            _ => format!("{scheme}://{host_part}:{}", self.port),
        }
    }
}

fn percent_encode_userinfo(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn percent_decode_userinfo(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Opens a TCP tunnel to `(target_host, target_port)` through the configured HTTP or SOCKS5 proxy.
pub async fn connect_via_upstream(
    proxy: &UpstreamProxy,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> Result<TcpStream, String> {
    tokio::time::timeout(timeout, async {
        let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
            .await
            .map_err(|e| format!("无法连接上游代理 {}：{e}", proxy.display_redacted()))?;
        let _ = stream.set_nodelay(true);

        match proxy.scheme {
            UpstreamProxyScheme::Http => {
                handshake_http_connect(&mut stream, proxy, target_host, target_port).await?;
            }
            UpstreamProxyScheme::Socks5 => {
                handshake_socks5(&mut stream, proxy, target_host, target_port).await?;
            }
        }
        Ok::<TcpStream, String>(stream)
    })
    .await
    .map_err(|_| format!("连接上游代理 {} 超时", proxy.display_redacted()))?
}

async fn handshake_http_connect(
    stream: &mut TcpStream,
    proxy: &UpstreamProxy,
    target_host: &str,
    target_port: u16,
) -> Result<(), String> {
    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };

    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(ref user) = proxy.username {
        let pass = proxy.password.as_deref().unwrap_or("");
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        req.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("向 HTTP 代理发送 CONNECT 请求失败：{e}"))?;

    // Read response header byte-by-byte until `\r\n\r\n` so no trailing TLS bytes are over-read.
    let mut buf = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    while buf.len() < 8192 {
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|e| format!("读取 HTTP 代理 CONNECT 响应失败：{e}"))?;
        if n == 0 {
            return Err("HTTP 代理在 CONNECT 握手期间提前关闭连接".to_string());
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }

    if !buf.ends_with(b"\r\n\r\n") {
        return Err("HTTP 代理 CONNECT 响应头过长或格式异常".to_string());
    }

    let header_text = String::from_utf8_lossy(&buf);
    let status_line = header_text.lines().next().unwrap_or("").trim();
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);

    if status_code != 200 {
        return Err(format!("HTTP 代理拒绝 CONNECT 隧道（{status_line}）"));
    }
    Ok(())
}

async fn handshake_socks5(
    stream: &mut TcpStream,
    proxy: &UpstreamProxy,
    target_host: &str,
    target_port: u16,
) -> Result<(), String> {
    let has_auth = proxy.username.is_some();
    if has_auth {
        stream
            .write_all(&[0x05, 0x02, 0x00, 0x02])
            .await
            .map_err(|e| format!("SOCKS5 握手发送失败：{e}"))?;
    } else {
        stream
            .write_all(&[0x05, 0x01, 0x00])
            .await
            .map_err(|e| format!("SOCKS5 握手发送失败：{e}"))?;
    }

    let mut greeting_reply = [0u8; 2];
    stream
        .read_exact(&mut greeting_reply)
        .await
        .map_err(|e| format!("SOCKS5 握手响应读取失败：{e}"))?;

    if greeting_reply[0] != 0x05 {
        return Err(format!(
            "上游不是有效的 SOCKS5 代理（版本 0x{:02x}）",
            greeting_reply[0]
        ));
    }

    match greeting_reply[1] {
        0x00 => {}
        0x02 => {
            let user = proxy.username.as_deref().unwrap_or("");
            let pass = proxy.password.as_deref().unwrap_or("");
            if user.len() > 255 || pass.len() > 255 {
                return Err("SOCKS5 用户名或密码超过 255 字节上限".to_string());
            }
            let mut auth_req = Vec::with_capacity(3 + user.len() + pass.len());
            auth_req.push(0x01);
            auth_req.push(user.len() as u8);
            auth_req.extend_from_slice(user.as_bytes());
            auth_req.push(pass.len() as u8);
            auth_req.extend_from_slice(pass.as_bytes());
            stream
                .write_all(&auth_req)
                .await
                .map_err(|e| format!("SOCKS5 发送认证失败：{e}"))?;

            let mut auth_reply = [0u8; 2];
            stream
                .read_exact(&mut auth_reply)
                .await
                .map_err(|e| format!("SOCKS5 读取认证结果失败：{e}"))?;
            if auth_reply[1] != 0x00 {
                return Err("SOCKS5 代理用户名或密码认证失败".to_string());
            }
        }
        0xFF => return Err("SOCKS5 代理拒绝了所有认证方式".to_string()),
        method => return Err(format!("SOCKS5 代理返回不支持的认证方式 0x{method:02x}")),
    }

    // Always use ATYP = 0x03 (domain name) so DNS resolves on the proxy side (socks5h semantics).
    let host_bytes = target_host.as_bytes();
    if host_bytes.is_empty() || host_bytes.len() > 255 {
        return Err(format!("无效的目标主机名 `{target_host}`"));
    }

    let mut connect_req = Vec::with_capacity(7 + host_bytes.len());
    connect_req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    connect_req.extend_from_slice(host_bytes);
    connect_req.extend_from_slice(&target_port.to_be_bytes());

    stream
        .write_all(&connect_req)
        .await
        .map_err(|e| format!("SOCKS5 发送 CONNECT 命令失败：{e}"))?;

    let mut rep_hdr = [0u8; 4];
    stream
        .read_exact(&mut rep_hdr)
        .await
        .map_err(|e| format!("SOCKS5 读取连接响应失败：{e}"))?;

    if rep_hdr[0] != 0x05 {
        return Err(format!("SOCKS5 响应版本异常：0x{:02x}", rep_hdr[0]));
    }
    if rep_hdr[1] != 0x00 {
        return Err(format!(
            "SOCKS5 代理连接 {target_host}:{target_port} 失败（错误码 0x{:02x}）",
            rep_hdr[1]
        ));
    }

    // Consume BND.ADDR + BND.PORT
    match rep_hdr[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream
                .read_exact(&mut skip)
                .await
                .map_err(|e| format!("SOCKS5 读取 IPv4 绑定地址失败：{e}"))?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .await
                .map_err(|e| format!("SOCKS5 读取域名长度失败：{e}"))?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            stream
                .read_exact(&mut skip)
                .await
                .map_err(|e| format!("SOCKS5 读取域名绑定地址失败：{e}"))?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream
                .read_exact(&mut skip)
                .await
                .map_err(|e| format!("SOCKS5 读取 IPv6 绑定地址失败：{e}"))?;
        }
        atyp => return Err(format!("SOCKS5 响应包含未知地址类型 0x{atyp:02x}")),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn parses_http_socks5_and_bare_host_port() {
        assert_eq!(UpstreamProxy::parse("").unwrap(), None);
        assert_eq!(UpstreamProxy::parse("   ").unwrap(), None);

        let bare = UpstreamProxy::parse("127.0.0.1:7890").unwrap().unwrap();
        assert_eq!(bare.scheme, UpstreamProxyScheme::Http);
        assert_eq!(bare.host, "127.0.0.1");
        assert_eq!(bare.port, 7890);
        assert_eq!(bare.display_redacted(), "http://127.0.0.1:7890");

        let socks = UpstreamProxy::parse("socks5://user:secret@127.0.0.1:1080")
            .unwrap()
            .unwrap();
        assert_eq!(socks.scheme, UpstreamProxyScheme::Socks5);
        assert_eq!(socks.host, "127.0.0.1");
        assert_eq!(socks.port, 1080);
        assert_eq!(socks.username.as_deref(), Some("user"));
        assert_eq!(socks.password.as_deref(), Some("secret"));
        assert_eq!(socks.display_redacted(), "socks5://127.0.0.1:1080");
        assert_eq!(
            socks.ureq_proxy_url(),
            "socks5h://user:secret@127.0.0.1:1080"
        );

        let socks5h = UpstreamProxy::parse("socks5h://127.0.0.1:7891")
            .unwrap()
            .unwrap();
        assert_eq!(socks5h.scheme, UpstreamProxyScheme::Socks5);

        assert!(UpstreamProxy::parse("ftp://127.0.0.1:21").is_err());
        assert!(UpstreamProxy::parse("http://127.0.0.1").is_err());
    }

    #[tokio::test]
    async fn connects_through_local_http_connect_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 256];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("CONNECT steamcommunity.com:443 HTTP/1.1\r\n"));
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nPING")
                .await
                .unwrap();
        });

        let proxy = UpstreamProxy::parse(&format!("http://{addr}"))
            .unwrap()
            .unwrap();
        let mut stream =
            connect_via_upstream(&proxy, "steamcommunity.com", 443, Duration::from_secs(2))
                .await
                .unwrap();

        let mut payload = [0u8; 4];
        stream.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"PING");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn connects_through_local_socks5_proxy_with_remote_dns() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut greet = [0u8; 3];
            sock.read_exact(&mut greet).await.unwrap();
            assert_eq!(greet, [0x05, 0x01, 0x00]);
            sock.write_all(&[0x05, 0x00]).await.unwrap();

            let mut hdr = [0u8; 5];
            sock.read_exact(&mut hdr).await.unwrap();
            assert_eq!(&hdr[..4], &[0x05, 0x01, 0x00, 0x03]);
            let len = hdr[4] as usize;
            let mut host_port = vec![0u8; len + 2];
            sock.read_exact(&mut host_port).await.unwrap();
            assert_eq!(&host_port[..len], b"steamcommunity.com");
            assert_eq!(
                u16::from_be_bytes([host_port[len], host_port[len + 1]]),
                443
            );

            sock.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            sock.write_all(b"PONG").await.unwrap();
        });

        let proxy = UpstreamProxy::parse(&format!("socks5://{addr}"))
            .unwrap()
            .unwrap();
        let mut stream =
            connect_via_upstream(&proxy, "steamcommunity.com", 443, Duration::from_secs(2))
                .await
                .unwrap();

        let mut payload = [0u8; 4];
        stream.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"PONG");
        server.await.unwrap();
    }
}
