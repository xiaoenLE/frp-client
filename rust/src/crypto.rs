//! frp v0.71 控制流加密（与 fatedier/golib/crypto 互通）：
//! 密钥 = PBKDF2-HMAC-SHA1(token, "crypto", 64 轮, 16 字节)，AES-128-CFB（整块反馈）。
//! 首次写入先发 16 字节随机 IV；读取端先读 16 字节 IV。

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

type HmacSha1 = Hmac<Sha1>;

/// 由 token 推导控制流密钥（PBKDF2-HMAC-SHA1，64 轮，取 16 字节）。
pub fn control_key(token: &str) -> [u8; 16] {
    let password = token.as_bytes();
    // frp 在启动时把 golib 的 DefaultSalt 从 "crypto" 改成了 "frp"
    let salt = b"frp";
    let mut out = [0u8; 16];
    let block = 1u32.to_be_bytes();
    let mut mac = <HmacSha1 as Mac>::new_from_slice(password).expect("hmac key");
    mac.update(salt);
    mac.update(&block);
    let mut u: [u8; 20] = mac.finalize().into_bytes().into();
    let mut t = u;
    for _ in 1..64 {
        let mut mac = <HmacSha1 as Mac>::new_from_slice(password).expect("hmac key");
        mac.update(&u);
        u = mac.finalize().into_bytes().into();
        for i in 0..20 {
            t[i] ^= u[i];
        }
    }
    out.copy_from_slice(&t[..16]);
    out
}

/// Go crypto/cipher 的 CFB（16 字节分段、带移位的流式寄存器）等价实现。
struct AesCfb {
    cipher: aes::Aes128,
    register: [u8; 16],
    keystream: [u8; 16],
    used: usize,
    decrypt: bool,
}

impl AesCfb {
    fn new(key: [u8; 16], iv: [u8; 16], decrypt: bool) -> Self {
        AesCfb {
            cipher: aes::Aes128::new(GenericArray::from_slice(&key)),
            register: iv,
            keystream: [0u8; 16],
            used: 16,
            decrypt,
        }
    }

    fn xor(&mut self, buf: &mut [u8]) {
        let mut i = 0;
        while i < buf.len() {
            if self.used == 16 {
                let mut block = GenericArray::clone_from_slice(&self.register);
                self.cipher.encrypt_block(&mut block);
                self.keystream.copy_from_slice(&block);
                self.used = 0;
            }
            let n = (16 - self.used).min(buf.len() - i);
            if self.decrypt {
                self.register[self.used..self.used + n].copy_from_slice(&buf[i..i + n]);
            }
            for k in 0..n {
                buf[i + k] ^= self.keystream[self.used + k];
            }
            if !self.decrypt {
                self.register[self.used..self.used + n].copy_from_slice(&buf[i..i + n]);
            }
            self.used += n;
            i += n;
        }
    }
}

/// 加密写一端：第 1 次写先发 IV，再写 AES-CFB 密文。
pub struct ControlWriter<W: AsyncWrite + Unpin> {
    inner: W,
    key: [u8; 16],
    cfb: Option<AesCfb>,
}

impl<W: AsyncWrite + Unpin> ControlWriter<W> {
    pub fn new(inner: W, key: [u8; 16]) -> Self {
        ControlWriter { inner, key, cfb: None }
    }

    pub async fn write_msg(&mut self, t: u8, body: &[u8]) -> std::io::Result<()> {
        if self.cfb.is_none() {
            let mut iv = [0u8; 16];
            getrandom::getrandom(&mut iv)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "random iv failed"))?;
            self.inner.write_all(&iv).await?;
            self.cfb = Some(AesCfb::new(self.key, iv, false));
        }
        let mut frame = Vec::with_capacity(9 + body.len());
        frame.push(t);
        frame.extend_from_slice(&(body.len() as i64).to_be_bytes());
        frame.extend_from_slice(body);
        if let Some(cfb) = self.cfb.as_mut() {
            cfb.xor(&mut frame);
        }
        self.inner.write_all(&frame).await?;
        self.inner.flush().await
    }
}

/// 解密读一端：先读 16 字节 IV，再按 frp 消息帧逐段解密。
pub struct ControlReader<R: AsyncRead + Unpin> {
    inner: R,
    key: [u8; 16],
    cfb: Option<AesCfb>,
}

impl<R: AsyncRead + Unpin> ControlReader<R> {
    pub fn new(inner: R, key: [u8; 16]) -> Self {
        ControlReader { inner, key, cfb: None }
    }

    pub async fn read_msg(&mut self) -> std::io::Result<(u8, Vec<u8>)> {
        if self.cfb.is_none() {
            let mut iv = [0u8; 16];
            self.inner.read_exact(&mut iv).await?;
            self.cfb = Some(AesCfb::new(self.key, iv, true));
        }
        let cfb = self.cfb.as_mut().unwrap();
        let mut tb = [0u8; 1];
        self.inner.read_exact(&mut tb).await?;
        cfb.xor(&mut tb);
        let mut lb = [0u8; 8];
        self.inner.read_exact(&mut lb).await?;
        cfb.xor(&mut lb);
        let len = i64::from_be_bytes(lb);
        if !(0..=8 * 1024 * 1024).contains(&len) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "消息长度非法"));
        }
        let mut buf = vec![0u8; len as usize];
        self.inner.read_exact(&mut buf).await?;
        cfb.xor(&mut buf);
        Ok((tb[0], buf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{:02x}", x)).collect()
    }

    #[test]
    fn key_matches_pbkdf2() {
        assert_eq!(hex(&control_key("testtoken")), "4bc487621739d8e3872d7d154e36a68c");
    }

    #[test]
    fn cfb_matches_openssl() {
        let key = control_key("testtoken");
        let iv: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let pt = b"hello world this is a test of cfb mode 1234567890";
        let expected = "9c7812db351e5e29edcface250445381a5d8280278af5431819a6d81f89ad9ce9df89e5779e68d0d5b9e33da2f9faa0612";

        // 一次性加密
        let mut buf = pt.to_vec();
        let mut enc = AesCfb::new(key, iv, false);
        enc.xor(&mut buf);
        assert_eq!(hex(&buf), expected);

        // 分片加密应得到同样结果
        let mut buf2 = pt.to_vec();
        let mut enc2 = AesCfb::new(key, iv, false);
        for chunk in buf2.chunks_mut(7) {
            enc2.xor(chunk);
        }
        assert_eq!(hex(&buf2), expected);

        // 分片解密
        let mut dec = AesCfb::new(key, iv, true);
        for chunk in buf2.chunks_mut(13) {
            dec.xor(chunk);
        }
        assert_eq!(&buf2[..], &pt[..]);
    }
}
