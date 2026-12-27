use tokio::io::AsyncBufReadExt;

pub(super) const MAX_MCP_LINE_BYTES: usize = 10 * 1024 * 1024;

pub(super) enum BoundedLine {
    Eof,
    Line(String),
    TooLarge,
}

pub(super) async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    buf.clear();
    let mut too_large = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if too_large {
                Ok(BoundedLine::TooLarge)
            } else if buf.is_empty() {
                Ok(BoundedLine::Eof)
            } else {
                let s = String::from_utf8(std::mem::take(buf))
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                Ok(BoundedLine::Line(s))
            };
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk_len = pos + 1;
            if !too_large {
                if buf.len() + chunk_len <= max_bytes {
                    buf.extend_from_slice(&available[..chunk_len]);
                } else {
                    too_large = true;
                    buf.clear();
                }
            }
            reader.consume(chunk_len);
            return if too_large {
                Ok(BoundedLine::TooLarge)
            } else {
                let s = String::from_utf8(std::mem::take(buf))
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                Ok(BoundedLine::Line(s))
            };
        } else {
            let chunk_len = available.len();
            if !too_large {
                if buf.len() + chunk_len <= max_bytes {
                    buf.extend_from_slice(available);
                } else {
                    too_large = true;
                    buf.clear();
                }
            }
            reader.consume(chunk_len);
        }
    }
}
