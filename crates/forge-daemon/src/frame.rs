//! NDJSON framing with a hard size limit.

use std::io;

use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FrameRead {
    /// A full line is in the buffer (without the newline).
    Frame,
    /// The stream ended before any byte.
    Eof,
    TooLarge,
}

/// Read one line into `buf` (cleared first), never buffering more than `max` bytes.
pub(crate) async fn read_frame<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> io::Result<FrameRead> {
    buf.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                FrameRead::Eof
            } else {
                FrameRead::Frame
            });
        }
        match available.iter().position(|b| *b == b'\n') {
            Some(at) => {
                if buf.len() + at > max {
                    reader.consume(at + 1);
                    return Ok(FrameRead::TooLarge);
                }
                buf.extend_from_slice(&available[..at]);
                reader.consume(at + 1);
                return Ok(FrameRead::Frame);
            }
            None => {
                let len = available.len();
                if buf.len() + len > max {
                    return Ok(FrameRead::TooLarge);
                }
                buf.extend_from_slice(available);
                reader.consume(len);
            }
        }
    }
}

pub(crate) async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    msg: &T,
) -> io::Result<()> {
    let line = serde_json::to_vec(msg).map_err(io::Error::other)?;
    write_line(writer, line).await
}

/// Write one already-serialized NDJSON frame.
pub(crate) async fn write_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    mut line: Vec<u8>,
) -> io::Result<()> {
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}
