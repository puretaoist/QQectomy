//! 自定义 WebSocket 传输层：为 HTTP CONNECT 与域名 SOCKS5 代理无缝桥接 `nostr-sdk`。

use async_wsocket::Message as SdkWsMessage;
use futures_util::stream::SplitSink;
use futures_util::{Sink, SinkExt, StreamExt};
use nostr_sdk::error::Error as SdkError;
use nostr_sdk::prelude::Url;
use nostr_sdk::transport::websocket::{WebSocketSink, WebSocketStream, WebSocketTransport};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{
    client_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream as TungsteniteStream,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProxyTarget {
    HttpConnect(String, u16),
    Socks5(String, u16),
}

pub(super) fn parse_proxy_url(raw: &str) -> Result<ProxyTarget, String> {
    let s = raw.trim();
    let (is_socks, rest) = if let Some(r) = s
        .strip_prefix("socks5h://")
        .or_else(|| s.strip_prefix("socks5://"))
    {
        (true, r)
    } else if let Some(r) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        (false, r)
    } else {
        (false, s)
    };
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit_once('@').map(|(_, a)| a).unwrap_or(authority);
    let (raw_host, port_str) = authority
        .rsplit_once(':')
        .ok_or_else(|| format!("代理缺少端口（示例 http://127.0.0.1:7890）: {raw}"))?;
    let host = raw_host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(raw_host);
    let port = port_str
        .parse::<u16>()
        .map_err(|_| format!("代理端口无效: {port_str}"))?;
    if host.is_empty() {
        return Err(format!("代理主机为空: {raw}"));
    }
    if is_socks {
        Ok(ProxyTarget::Socks5(host.to_string(), port))
    } else {
        Ok(ProxyTarget::HttpConnect(host.to_string(), port))
    }
}

pub(super) fn resolve_effective_proxy(proxy_url: Option<&str>) -> Option<ProxyTarget> {
    let env_proxy = std::env::var("HTTPS_PROXY")
        .or_else(|_| std::env::var("https_proxy"))
        .or_else(|_| std::env::var("HTTP_PROXY"))
        .or_else(|_| std::env::var("http_proxy"))
        .or_else(|_| std::env::var("ALL_PROXY"))
        .ok();
    let effective = proxy_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_proxy.as_deref().map(str::trim).filter(|s| !s.is_empty()))?;
    parse_proxy_url(effective).ok()
}

/// 自定义 WebSocket 传输层：为国内常见的 HTTP CONNECT 代理（`http://127.0.0.1:7890`）
/// 以及域名形式的 SOCKS5 代理无缝桥接 `nostr-sdk`。
#[derive(Debug, Clone)]
pub(super) struct ProxyWsTransport {
    target: ProxyTarget,
}

impl ProxyWsTransport {
    pub(super) fn new(target: ProxyTarget) -> Self {
        Self { target }
    }
}

impl WebSocketTransport for ProxyWsTransport {
    fn support_ping(&self) -> bool {
        true
    }

    fn connect<'a>(
        &'a self,
        url: &'a Url,
        _proxy: Option<SocketAddr>,
    ) -> Pin<Box<dyn Future<Output = Result<(WebSocketSink, WebSocketStream), SdkError>> + Send + 'a>>
    {
        Box::pin(async move {
            let host = url
                .host_str()
                .ok_or_else(|| SdkError::transport("中继地址缺少主机名"))?;
            let port = url
                .port_or_known_default()
                .ok_or_else(|| SdkError::transport("中继地址缺少端口"))?;
            let tls = url.scheme() == "wss";

            let tcp = dial_via_proxy(&self.target, host, port)
                .await
                .map_err(SdkError::transport)?;
            let _ = tcp.set_nodelay(true);

            let connector = if tls {
                Some(Connector::Rustls(crate::tls_client_config()))
            } else {
                Some(Connector::Plain)
            };

            let request = url
                .as_str()
                .into_client_request()
                .map_err(SdkError::transport)?;
            let (ws_stream, _) =
                Box::pin(client_async_tls_with_config(request, tcp, None, connector))
                    .await
                    .map_err(SdkError::transport)?;

            let (tx, rx) = ws_stream.split();
            let sink: WebSocketSink = Box::pin(ProxyWsSink(tx));
            let stream: WebSocketStream = Box::pin(rx.filter_map(|res| {
                let mapped = match res {
                    Ok(msg) => tungstenite_to_sdk_message(msg).map(Ok),
                    Err(e) => Some(Err(SdkError::transport(e))),
                };
                std::future::ready(mapped)
            }));
            Ok((sink, stream))
        })
    }
}

fn tungstenite_to_sdk_message(msg: WsMessage) -> Option<SdkWsMessage> {
    match msg {
        WsMessage::Text(text) => Some(SdkWsMessage::Text(text.to_string())),
        WsMessage::Binary(data) => Some(SdkWsMessage::Binary(data.to_vec())),
        WsMessage::Ping(data) => Some(SdkWsMessage::Ping(data.to_vec())),
        WsMessage::Pong(data) => Some(SdkWsMessage::Pong(data.to_vec())),
        WsMessage::Close(frame) => Some(SdkWsMessage::Close(frame.map(Into::into))),
        WsMessage::Frame(_) => None,
    }
}

struct ProxyWsSink(SplitSink<TungsteniteStream<MaybeTlsStream<TcpStream>>, WsMessage>);

impl Sink<SdkWsMessage> for ProxyWsSink {
    type Error = SdkError;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0)
            .poll_ready_unpin(cx)
            .map_err(SdkError::transport)
    }

    fn start_send(mut self: Pin<&mut Self>, item: SdkWsMessage) -> Result<(), Self::Error> {
        Pin::new(&mut self.0)
            .start_send_unpin(item.into())
            .map_err(SdkError::transport)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0)
            .poll_flush_unpin(cx)
            .map_err(SdkError::transport)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0)
            .poll_close_unpin(cx)
            .map_err(SdkError::transport)
    }
}

async fn dial_via_proxy(
    target: &ProxyTarget,
    dst_host: &str,
    dst_port: u16,
) -> Result<TcpStream, String> {
    match target {
        ProxyTarget::HttpConnect(ph, pp) => {
            let mut s = TcpStream::connect((ph.as_str(), *pp))
                .await
                .map_err(|e| format!("连接代理 {ph}:{pp} 失败: {e}"))?;
            let req = format!(
                "CONNECT {dst_host}:{dst_port} HTTP/1.1\r\nHost: {dst_host}:{dst_port}\r\nProxy-Connection: Keep-Alive\r\n\r\n"
            );
            s.write_all(req.as_bytes())
                .await
                .map_err(|e| format!("发送代理 CONNECT 失败: {e}"))?;
            let mut resp = Vec::with_capacity(256);
            let mut byte = [0u8; 1];
            while resp.len() < 4096 {
                let n = s
                    .read(&mut byte)
                    .await
                    .map_err(|e| format!("读取代理响应失败: {e}"))?;
                if n == 0 {
                    return Err("代理提前关闭连接".to_string());
                }
                resp.push(byte[0]);
                if resp.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&resp);
            let first_line = head.lines().next().unwrap_or("");
            if !first_line.contains(" 200") {
                return Err(format!("代理拒绝 CONNECT: {first_line}"));
            }
            Ok(s)
        }
        ProxyTarget::Socks5(ph, pp) => {
            let mut s = TcpStream::connect((ph.as_str(), *pp))
                .await
                .map_err(|e| format!("连接 SOCKS5 {ph}:{pp} 失败: {e}"))?;
            s.write_all(&[0x05, 0x01, 0x00])
                .await
                .map_err(|e| format!("SOCKS5 握手失败: {e}"))?;
            let mut greet = [0u8; 2];
            s.read_exact(&mut greet)
                .await
                .map_err(|e| format!("SOCKS5 握手响应失败: {e}"))?;
            if greet != [0x05, 0x00] {
                return Err(format!("SOCKS5 认证方式不受支持: {greet:?}"));
            }
            let host_bytes = dst_host.as_bytes();
            if host_bytes.len() > 255 {
                return Err("域名过长".to_string());
            }
            let mut req = Vec::with_capacity(7 + host_bytes.len());
            req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
            req.extend_from_slice(host_bytes);
            req.extend_from_slice(&dst_port.to_be_bytes());
            s.write_all(&req)
                .await
                .map_err(|e| format!("SOCKS5 连接请求失败: {e}"))?;
            let mut rep = [0u8; 4];
            s.read_exact(&mut rep)
                .await
                .map_err(|e| format!("SOCKS5 响应失败: {e}"))?;
            if rep[1] != 0x00 {
                return Err(format!("SOCKS5 连接失败码: 0x{:02x}", rep[1]));
            }
            let skip = match rep[3] {
                0x01 => 4 + 2,
                0x04 => 16 + 2,
                0x03 => {
                    let mut len_b = [0u8; 1];
                    s.read_exact(&mut len_b)
                        .await
                        .map_err(|e| format!("SOCKS5 读域名长失败: {e}"))?;
                    len_b[0] as usize + 2
                }
                _ => return Err("SOCKS5 地址类型无效".to_string()),
            };
            let mut sink = vec![0u8; skip];
            s.read_exact(&mut sink)
                .await
                .map_err(|e| format!("SOCKS5 尾部读取失败: {e}"))?;
            Ok(s)
        }
    }
}
