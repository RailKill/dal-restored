//! A minimal HTTP/1.0 server, enough for `DALPatch.run`'s WinINet client.
//!
//! The launcher sends bare `GET <path> HTTP/1.0` requests with no headers and
//! expects the response body to be the file content, so we only need a request
//! line, a status line and `Content-Length`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// A parsed request line.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub target: String,
}

impl Request {
    /// Path segments after normalising backslashes to forward slashes,
    /// dropping empties. WinINet delivers `.\DAL\DAL_OBT_SG\FILELIST.DAT` as
    /// `/.//DAL//DAL_OBT_SG/FILELIST.DAT`, so the last segment is the file.
    pub fn segments(&self) -> Vec<String> {
        self.target
            .replace('\\', "/")
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// Upper-cased last path segment, or "" when the target is empty.
    pub fn base_name(&self) -> String {
        self.segments()
            .last()
            .map(|s| s.to_uppercase())
            .unwrap_or_default()
    }
}

/// A response to send back.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(content_type: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            content_type: content_type.into(),
            body,
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            status: 404,
            content_type: "text/html".into(),
            body: format!(
                "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\n\
                 <title>404 Not Found</title>\n<h1>Not Found</h1><p>{message}</p>\n"
            )
            .into_bytes(),
        }
    }

    fn reason(&self) -> &'static str {
        match self.status {
            200 => "OK",
            404 => "Not Found",
            _ => "Status",
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.0 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.status,
            self.reason(),
            self.content_type,
            self.body.len()
        )
        .into_bytes();
        out.extend_from_slice(&self.body);
        out
    }
}

/// Read one request from `stream`. `Ok(None)` when the peer sent nothing.
pub fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    if method.is_empty() || target.is_empty() {
        return Ok(None);
    }
    Ok(Some(Request { method, target }))
}

/// Write `response` and flush.
pub fn write_response(stream: &mut TcpStream, response: &Response) -> std::io::Result<()> {
    stream.write_all(&response.to_bytes())?;
    stream.flush()
}

/// Drain whatever the client still sends after the request line, so a piped
/// connection never sees a reset before we close it.
pub fn drain(stream: &mut TcpStream) {
    let mut sink = [0u8; 1024];
    while let Ok(read) = stream.read(&mut sink) {
        if read == 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_split_both_slash_kinds() {
        let request = Request {
            method: "GET".into(),
            target: "/.//DAL//DAL_OBT_SG/FILELIST.DAT".into(),
        };
        assert_eq!(request.base_name(), "FILELIST.DAT");
    }

    #[test]
    fn backslash_targets_work_too() {
        let request = Request {
            method: "GET".into(),
            target: ".\\DAL\\DUEL.INI".into(),
        };
        assert_eq!(request.segments(), [".", "DAL", "DUEL.INI"]);
        assert_eq!(request.base_name(), "DUEL.INI");
    }
}
