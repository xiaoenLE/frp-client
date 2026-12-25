//! 极简 WebSocket 客户端流（RFC 6455），给 `transport.protocol = "websocket" / "wss"` 用。
//! 只实现 frp 隧道需要的部分：HTTP Upgrade 握手（路径 `/~!frp`）、二进制帧（客户端掩码）、
//! 分片/续帧、Ping/Pong、Close。实现 tokio 的 AsyncRead / AsyncWrite，可继续套 TLS 或 yamux。

use std::pin::Pin;
use std::task::{Context, Poll};

use base64::Engine;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

const WS_PATH: &str = "/~!frp";
const MAX_FRAME: usize = 64 * 1024;
const MAX_READ_BUF: usize = 32 * 1024 * 1024;

pub struct WsStream<S> {
    io: S,
    /// 已从底层读入、尚未解析的原始字节
    inbuf: Vec<u8>,
    /// 已解出的载荷
    rbuf: Vec<u8>,
    rpos: usize,
    eof: bool,
    close_sent: bool,
    /// 待写出的帧（数据帧 / Pong / Close）
    out: Vec<u8>,
    out_pos: usize,
}

enum Parsed {
    Data(Vec<u8>),
    Ping(Vec<u8>),
    Close,
}

fn encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(len + 14);
    out.push(0x80 | (opcode & 0x0f)); // FIN | opcode
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= 0xFFFF {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let mut mask = [0u8; 4];
    let _ = getrandom::getrandom(&mut mask);
    out.extend_from_slice(&mask);
    for (i, b) in payload.iter().enumerate() {
        out.push(b ^ mask[i & 3]);
    }
    out
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

impl<S: AsyncRead + AsyncWrite + Unpin> WsStream<S> {
    fn new(io: S) -> Self {
        WsStream {
            io,
            inbuf: Vec::new(),
            rbuf: Vec::new(),
            rpos: 0,
            eof: false,
            close_sent: false,
            out: Vec::new(),
            out_pos: 0,
        }
    }

    fn parse_frames(&self) -> (usize, Vec<Parsed>) {
        let mut frames = Vec::new();
        let buf = &self.inbuf;
        let mut i = 0usize;
        while buf.len() >= i + 2 {
            let b0 = buf[i];
            let b1 = buf[i + 1];
            let opcode = b0 & 0x0f;
            let masked = (b1 & 0x80) != 0;
            let mut len = (b1 & 0x7f) as usize;
            let mut off = i + 2;
            if len == 126 {
                if buf.len() < off + 2 {
                    break;
                }
                len = u16::from_be_bytes([buf[off], buf[off + 1]]) as usize;
                off += 2;
            } else if len == 127 {
                if buf.len() < off + 8 {
                    break;
                }
                let mut a = [0u8; 8];
                a.copy_from_slice(&buf[off..off + 8]);
                len = u64::from_be_bytes(a) as usize;
                off += 8;
            }
            let mask = if masked {
                if buf.len() < off + 4 {
                    break;
                }
                let m = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
                off += 4;
                Some(m)
            } else {
                None
            };
            if len > MAX_READ_BUF {
                // 异常的巨帧：直接当关闭处理
                frames.push(Parsed::Close);
                i = buf.len();
                break;
            }
            if buf.len() < off + len {
                break;
            }
            let mut payload = buf[off..off + len].to_vec();
            if let Some(m) = mask {
                for (k, b) in payload.iter_mut().enumerate() {
                    *b ^= m[k & 3];
                }
            }
            match opcode {
                // 文本/二进制/续帧：当成同一条字节流
                0x0 | 0x1 | 0x2 => {
                    if !payload.is_empty() {
                        frames.push(Parsed::Data(payload));
                    }
                }
                0x8 => frames.push(Parsed::Close),
                0x9 => frames.push(Parsed::Ping(payload)),
                0xA => {}
                _ => {}
            }
            i = off + len;
        }
        (i, frames)
    }

    fn poll_flush_out(&mut self, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        while self.out_pos < self.out.len() {
            match Pin::new(&mut self.io).poll_write(cx, &self.out[self.out_pos..]) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "websocket 写入返回 0",
                    )))
                }
                Poll::Ready(Ok(n)) => self.out_pos += n,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        self.out.clear();
        self.out_pos = 0;
        Poll::Ready(Ok(()))
    }
}

/// 发起 WebSocket 握手（`GET /~!frp`），成功后返回可当字节流用的 `WsStream`。
pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(mut io: S, host: &str) -> std::io::Result<WsStream<S>> {
    let mut raw_key = [0u8; 16];
    getrandom::getrandom(&mut raw_key)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "random key failed"))?;
    let key = base64::engine::general_purpose::STANDARD.encode(raw_key);
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        WS_PATH, host, host, key
    );
    io.write_all(req.as_bytes()).await?;
    io.flush().await?;

    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut tmp = [0u8; 512];
    let header_end = loop {
        let n = io.read(&mut tmp).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "websocket 握手时服务端关闭了连接",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > 16384 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "websocket 握手响应头过长",
            ));
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let status: Vec<&str> = first.split_whitespace().collect();
    if status.len() < 2 || status[1] != "101" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            format!("websocket 握手失败：{}", first.trim()),
        ));
    }
    // 校验 Sec-WebSocket-Accept（有就校验，缺了不拦）
    let mut accept: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("sec-websocket-accept") {
                accept = Some(v.trim().to_string());
            }
        }
    }
    if let Some(got) = accept {
        let mut h = Sha1::new();
        h.update(key.as_bytes());
        h.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let expect = base64::engine::general_purpose::STANDARD.encode(h.finalize());
        if got != expect {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "websocket 握手校验失败（Sec-WebSocket-Accept 不匹配）",
            ));
        }
    }

    let mut ws = WsStream::new(io);
    if buf.len() > header_end {
        ws.inbuf.extend_from_slice(&buf[header_end..]);
    }
    Ok(ws)
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for WsStream<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        loop {
            // 1) 先把已解出的数据交给调用方
            if self.rpos < self.rbuf.len() {
                let n = (self.rbuf.len() - self.rpos).min(buf.remaining());
                if n == 0 {
                    return Poll::Ready(Ok(()));
                }
                let start = self.rpos;
                buf.put_slice(&self.rbuf[start..start + n]);
                self.rpos += n;
                if self.rpos == self.rbuf.len() {
                    self.rbuf.clear();
                    self.rpos = 0;
                }
                return Poll::Ready(Ok(()));
            }
            // 2) 把待发送的控制帧（Pong / Close）发出去
            match self.poll_flush_out(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
            if self.eof {
                return Poll::Ready(Ok(()));
            }
            // 3) 解析已读入的帧
            let (consumed, frames) = self.parse_frames();
            if consumed > 0 {
                self.inbuf.drain(..consumed);
            }
            if !frames.is_empty() {
                let mut got_data = false;
                for f in frames {
                    match f {
                        Parsed::Data(d) => {
                            if self.rbuf.len() > MAX_READ_BUF {
                                self.eof = true;
                                return Poll::Ready(Err(std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    "websocket 接收缓冲过大",
                                )));
                            }
                            self.rbuf.extend_from_slice(&d);
                            got_data = true;
                        }
                        Parsed::Ping(p) => {
                            self.out.extend_from_slice(&encode_frame(0x0A, &p));
                        }
                        Parsed::Close => {
                            if !self.close_sent {
                                self.out.extend_from_slice(&encode_frame(0x8, &[]));
                            }
                            self.eof = true;
                        }
                    }
                }
                if got_data {
                    continue;
                }
                continue;
            }
            if self.eof {
                return Poll::Ready(Ok(()));
            }
            // 4) 从底层读更多字节
            let mut tmp = [0u8; 8192];
            let mut rb = ReadBuf::new(&mut tmp);
            match Pin::new(&mut self.io).poll_read(cx, &mut rb) {
                Poll::Ready(Ok(())) => {
                    let n = rb.filled().len();
                    if n == 0 {
                        self.eof = true;
                        return Poll::Ready(Ok(()));
                    }
                    self.inbuf.extend_from_slice(&tmp[..n]);
                    continue;
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WsStream<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        // 先清空上次没写完的帧
        match self.poll_flush_out(cx) {
            Poll::Ready(Ok(())) => {}
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Pending => return Poll::Pending,
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let n = buf.len().min(MAX_FRAME);
        let frame = encode_frame(0x02, &buf[..n]);
        let mut pos = 0usize;
        while pos < frame.len() {
            match Pin::new(&mut self.io).poll_write(cx, &frame[pos..]) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "websocket 写入返回 0",
                    )))
                }
                Poll::Ready(Ok(k)) => pos += k,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => break,
            }
        }
        if pos < frame.len() {
            self.out = frame;
            self.out_pos = pos;
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.poll_flush_out(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.poll_flush_out(cx) {
            Poll::Ready(Ok(())) => {}
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Pending => return Poll::Pending,
        }
        if !self.close_sent {
            self.close_sent = true;
            self.out.extend_from_slice(&encode_frame(0x8, &[]));
            match self.poll_flush_out(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masked_frame_layout() {
        // 引擎生成的客户端帧必须是 FIN=1、MASK=1、opcode=2（二进制），且载荷能还原
        let payload = b"hello";
        let f = encode_frame(0x02, payload);
        assert_eq!(f[0], 0x82);
        assert_eq!(f[1], 0x80 | 5);
        let mask = &f[2..6];
        let body: Vec<u8> = f[6..].iter().enumerate().map(|(i, b)| b ^ mask[i & 3]).collect();
        assert_eq!(&body, payload);
    }

    #[test]
    fn parse_server_frames() {
        let mut raw = Vec::new();
        // 一条 8 字节二进制帧
        raw.push(0x82);
        raw.push(8);
        raw.extend_from_slice(b"abcdefgh");
        // 一条 ping 帧
        raw.push(0x89);
        raw.push(2);
        raw.extend_from_slice(b"hi");
        let ws: WsStream<tokio::io::DuplexStream> = WsStream::new({
            let (a, _b) = tokio::io::duplex(16);
            a
        });
        let mut ws = ws;
        ws.inbuf = raw;
        let (consumed, frames) = ws.parse_frames();
        assert_eq!(consumed, 10 + 4);
        assert_eq!(frames.len(), 2);
        match &frames[0] {
            Parsed::Data(d) => assert_eq!(d, b"abcdefgh"),
            _ => panic!("expect data"),
        }
        match &frames[1] {
            Parsed::Ping(p) => assert_eq!(p, b"hi"),
            _ => panic!("expect ping"),
        }
    }
}
