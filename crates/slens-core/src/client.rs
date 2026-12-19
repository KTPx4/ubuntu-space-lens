//! Minimal blocking HTTP/1.1 client over the daemon's Unix socket (std only).
//! Used by the CLI, the MCP server and the GUI backend.

use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(&self) -> Result<serde_json::Value> {
        serde_json::from_slice(&self.body).context("daemon returned invalid JSON")
    }
}

fn connect(sock: &Path, timeout: Duration) -> Result<UnixStream> {
    let s = UnixStream::connect(sock).with_context(|| format!("connect {}", sock.display()))?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(s)
}

/// Is a daemon listening on this socket?
pub fn daemon_alive(sock: &Path) -> bool {
    request(sock, "GET", "/v1/ping", None, &[], Duration::from_millis(800)).map(|r| r.status == 200).unwrap_or(false)
}

fn write_request(s: &mut UnixStream, method: &str, path: &str, body: Option<&[u8]>, headers: &[(&str, &str)]) -> Result<()> {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nUser-Agent: slens/{}\r\n", crate::VERSION);
    for (k, v) in headers {
        if k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
            bail!("bad header");
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes())?;
    if let Some(b) = body {
        s.write_all(b)?;
    }
    Ok(())
}

fn read_head(r: &mut BufReader<UnixStream>) -> Result<(u16, bool, Option<usize>)> {
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status: u16 = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).context("bad status line")?;
    let mut chunked = false;
    let mut len = None;
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            break;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
                chunked = true;
            } else if k == "content-length" {
                len = v.parse().ok();
            }
        }
    }
    Ok((status, chunked, len))
}

fn read_chunk(r: &mut BufReader<UnixStream>) -> Result<Option<Vec<u8>>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16).context("bad chunk size")?;
    if size == 0 {
        return Ok(None);
    }
    let mut buf = vec![0u8; size];
    r.read_exact(&mut buf)?;
    let mut crlf = [0u8; 2];
    r.read_exact(&mut crlf)?;
    Ok(Some(buf))
}

pub fn request(
    sock: &Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Result<Response> {
    let mut s = connect(sock, timeout)?;
    write_request(&mut s, method, path, body, headers)?;
    let mut r = BufReader::new(s);
    let (status, chunked, len) = read_head(&mut r)?;
    let mut body = Vec::new();
    if chunked {
        while let Some(c) = read_chunk(&mut r)? {
            body.extend_from_slice(&c);
        }
    } else if let Some(n) = len {
        body.resize(n, 0);
        r.read_exact(&mut body)?;
    } else {
        r.read_to_end(&mut body)?;
    }
    Ok(Response { status, body })
}

/// Follow a Server-Sent Events stream; `on_data` gets each `data:` payload and
/// returns false to stop.
pub fn sse(sock: &Path, path: &str, headers: &[(&str, &str)], mut on_data: impl FnMut(&str) -> bool) -> Result<()> {
    let mut s = connect(sock, Duration::from_secs(3600))?;
    write_request(&mut s, "GET", path, None, headers)?;
    let mut r = BufReader::new(s);
    let (status, chunked, _) = read_head(&mut r)?;
    if status != 200 {
        bail!("event stream returned HTTP {status}");
    }
    let mut pending = String::new();
    loop {
        let piece = if chunked {
            match read_chunk(&mut r)? {
                Some(c) => String::from_utf8_lossy(&c).into_owned(),
                None => return Ok(()),
            }
        } else {
            let mut l = String::new();
            if r.read_line(&mut l)? == 0 {
                return Ok(());
            }
            l
        };
        pending.push_str(&piece);
        while let Some(i) = pending.find('\n') {
            let line: String = pending.drain(..=i).collect();
            if let Some(d) = line.trim_end().strip_prefix("data:")
                && !on_data(d.trim_start())
            {
                return Ok(());
            }
        }
    }
}
