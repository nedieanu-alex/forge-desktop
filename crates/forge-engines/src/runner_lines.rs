//! Line-oriented stdout reader with the 8 MiB line cap.

use std::io::{self, BufRead, BufReader, Read};

/// Maximum bytes in one stdout line, excluding the line ending.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineRead {
    /// One complete line, without its LF or CRLF ending. Bytes are passed through exactly;
    /// UTF-8 validation belongs to the stream parser.
    Line(Vec<u8>),
    Eof,
    /// A line crossed [`MAX_LINE_BYTES`]. `seen` is a lower bound on its size.
    TooLong {
        seen: usize,
    },
}

/// A blocking raw-byte line reader. It handles LF and CRLF and never lets one line grow
/// past the cap.
pub struct BoundedLineReader<R> {
    inner: BufReader<R>,
}

impl<R: Read> BoundedLineReader<R> {
    pub fn new(read: R) -> Self {
        BoundedLineReader {
            inner: BufReader::with_capacity(64 * 1024, read),
        }
    }

    /// Read one line. A final unterminated line at EOF is still a line.
    pub fn read_line(&mut self) -> io::Result<LineRead> {
        let mut line = Vec::new();
        loop {
            let available = self.inner.fill_buf()?;
            if available.is_empty() {
                if line.is_empty() {
                    return Ok(LineRead::Eof);
                }
                strip_cr(&mut line);
                return Ok(LineRead::Line(line));
            }

            let newline = available.iter().position(|byte| *byte == b'\n');
            let take = newline.unwrap_or(available.len());
            if line.len() + take > MAX_LINE_BYTES {
                let seen = line.len() + take;
                let consume = take + usize::from(newline.is_some());
                self.inner.consume(consume);
                return Ok(LineRead::TooLong { seen });
            }

            line.extend_from_slice(&available[..take]);
            if newline.is_some() {
                self.inner.consume(take + 1);
                strip_cr(&mut line);
                return Ok(LineRead::Line(line));
            }
            self.inner.consume(take);
        }
    }
}

fn strip_cr(line: &mut Vec<u8>) {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
}
