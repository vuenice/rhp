//! `Content-Length` framing of JSON-RPC messages.

use std::io::{self, BufRead, Read, Write};

use serde_json::Value;

/// Largest accepted message body. A longer one is skipped without being buffered.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Largest accepted header line.
const MAX_HEADER_LINE_BYTES: u64 = 8 * 1024;

/// Outcome of reading one frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// A complete message body.
    Body(Vec<u8>),
    /// A frame that cannot be used. The stream is positioned after it.
    Invalid(String),
    /// End of input.
    Eof,
}

/// Read the next frame.
pub fn read_frame(input: &mut impl BufRead) -> io::Result<Frame> {
    let mut length: Option<Result<u64, String>> = None;
    let mut saw_header = false;

    loop {
        let mut line = Vec::new();
        let read = input
            .by_ref()
            .take(MAX_HEADER_LINE_BYTES)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(Frame::Eof);
        }

        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        if line.is_empty() {
            // Tolerate stray blank lines between two frames.
            if !saw_header {
                continue;
            }
            break;
        }
        saw_header = true;

        let content_length = line
            .split_once(':')
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case("Content-Length"));
        if let Some((_, value)) = content_length {
            let value = value.trim();
            length = Some(
                value
                    .parse()
                    .map_err(|_| format!("invalid Content-Length '{}'", value)),
            );
        }
    }

    let length = match length {
        Some(Ok(length)) => length,
        Some(Err(message)) => return Ok(Frame::Invalid(message)),
        None => return Ok(Frame::Invalid("missing Content-Length header".to_string())),
    };

    let mut body_input = input.by_ref().take(length);
    if length > MAX_BODY_BYTES {
        io::copy(&mut body_input, &mut io::sink())?;
        return Ok(Frame::Invalid(format!(
            "message of {} bytes exceeds the limit of {} bytes",
            length, MAX_BODY_BYTES
        )));
    }

    // The buffer grows with the bytes received, not with the announced length.
    let mut body = Vec::new();
    let read = body_input.read_to_end(&mut body)?;
    if (read as u64) < length {
        return Ok(Frame::Eof);
    }
    Ok(Frame::Body(body))
}

/// Write one message and flush it.
pub fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(mut input: &[u8]) -> Vec<Frame> {
        let mut frames = Vec::new();
        loop {
            let frame = read_frame(&mut input).expect("reading from a slice cannot fail");
            if frame == Frame::Eof {
                return frames;
            }
            frames.push(frame);
        }
    }

    #[test]
    fn reads_consecutive_frames_and_other_headers() {
        let input = b"Content-Length: 2\r\n\r\n{}content-length:3\r\nContent-Type: x\r\n\r\n[1]";
        assert_eq!(
            frames(input),
            vec![Frame::Body(b"{}".to_vec()), Frame::Body(b"[1]".to_vec())]
        );
    }

    #[test]
    fn reports_an_unusable_header_and_reads_on() {
        let input = b"Content-Length: -1\r\n\r\nX-Other: 1\r\n\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(
            frames(input),
            vec![
                Frame::Invalid("invalid Content-Length '-1'".to_string()),
                Frame::Invalid("missing Content-Length header".to_string()),
                Frame::Body(b"{}".to_vec()),
            ]
        );
    }

    #[test]
    fn truncated_or_oversized_bodies_do_not_allocate_the_announced_length() {
        assert_eq!(frames(b"Content-Length: 60000000\r\n\r\n{}"), Vec::new());
        let input = format!("Content-Length: {}\r\n\r\n{{}}", u64::MAX);
        assert!(matches!(
            frames(input.as_bytes()).as_slice(),
            [Frame::Invalid(_)]
        ));
    }
}
