//! One compact JSON value per frame, prefixed by its byte length as a big-endian u32.
//! Set socket deadlines before use and discard the connection after a framing error.
//! Callers still authenticate peers and validate envelope IDs, capabilities and payloads.

use std::io::{self, Read, Write};

use serde::{Serialize, de::DeserializeOwned};
use thiserror::Error;

use crate::{MAX_JSON_FRAME_BYTES, WireValidationError, validate_json_frame_size};

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("mesh frame I/O failed")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Size(#[from] WireValidationError),
    #[error("empty mesh frame")]
    Empty,
    #[error("invalid mesh JSON")]
    Json(#[from] serde_json::Error),
}

/// Read exactly one frame, leaving subsequent frames in the stream.
pub fn read_json_frame<T: DeserializeOwned>(reader: &mut impl Read) -> Result<T, FrameError> {
    let mut prefix = [0; 4];
    reader.read_exact(&mut prefix)?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len == 0 {
        return Err(FrameError::Empty);
    }
    if len > MAX_JSON_FRAME_BYTES {
        return Err(WireValidationError::FrameTooLarge.into());
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body)?;
    validate_json_frame_size(&body)?;
    Ok(serde_json::from_slice(&body)?)
}

/// Serialize within the frame budget before writing any bytes to the stream.
/// The caller is responsible for flushing a buffered writer.
pub fn write_json_frame<T: Serialize + ?Sized>(writer: &mut impl Write, value: &T) -> Result<(), FrameError> {
    let mut body = LimitedBuffer::default();
    let result = serde_json::to_writer(&mut body, value);
    if body.overflow {
        return Err(WireValidationError::FrameTooLarge.into());
    }
    result?;
    let len = u32::try_from(body.bytes.len()).map_err(|_| WireValidationError::FrameTooLarge)?;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(&body.bytes)?;
    Ok(())
}

#[derive(Default)]
struct LimitedBuffer {
    bytes: Vec<u8>,
    overflow: bool,
}

impl Write for LimitedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_JSON_FRAME_BYTES - self.bytes.len() {
            self.overflow = true;
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        // Avoid Vec's final capacity doubling above the frame budget for large captures.
        if self.bytes.len() + buf.len() > self.bytes.capacity() && self.bytes.capacity() > MAX_JSON_FRAME_BYTES / 2 {
            self.bytes.reserve_exact(MAX_JSON_FRAME_BYTES - self.bytes.len());
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
