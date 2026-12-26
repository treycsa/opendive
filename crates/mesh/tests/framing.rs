use std::io::{self, ErrorKind, Read};

use opendive_mesh::framing::{FrameError, read_json_frame, write_json_frame};
use opendive_mesh::{MAX_JSON_FRAME_BYTES, PROTOCOL_VERSION, ProtocolVersion, WireValidationError};

#[test]
fn consecutive_frames_survive_short_reads_and_count_utf8_bytes() {
    let mut wire = Vec::new();
    write_json_frame(&mut wire, "\u{e9}").unwrap();
    assert_eq!(&wire[..4], &4_u32.to_be_bytes());
    write_json_frame(&mut wire, &PROTOCOL_VERSION).unwrap();

    struct Fragmented<'a>(&'a [u8]);
    impl Read for Fragmented<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }
    let mut stream = Fragmented(&wire);
    assert_eq!(read_json_frame::<String>(&mut stream).unwrap(), "\u{e9}");
    assert_eq!(read_json_frame::<ProtocolVersion>(&mut stream).unwrap(), PROTOCOL_VERSION);
}

#[test]
fn oversized_prefix_leaves_body_unread() {
    for len in [MAX_JSON_FRAME_BYTES as u32 + 1, u32::MAX] {
        let mut wire = len.to_be_bytes().to_vec();
        wire.extend_from_slice(b"null");
        let mut stream = wire.as_slice();
        assert!(matches!(
            read_json_frame::<()>(&mut stream),
            Err(FrameError::Size(WireValidationError::FrameTooLarge))
        ));
        assert_eq!(stream, b"null");
    }
}

#[test]
fn rejects_empty_truncated_malformed_and_multiple_values() {
    assert!(matches!(read_json_frame::<()>(&mut &[0; 4][..]), Err(FrameError::Empty)));
    for mut stream in [b"\0\0".as_slice(), b"\0\0\0\x04nu"] {
        assert!(matches!(read_json_frame::<()>(&mut stream), Err(FrameError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof));
    }
    for mut stream in [b"\0\0\0\x01?".as_slice(), b"\0\0\0\x030 0"] {
        assert!(matches!(read_json_frame::<u8>(&mut stream), Err(FrameError::Json(_))));
    }
}

#[test]
fn exact_limit_round_trips_but_json_escaping_can_exceed_it() {
    let mut body = "x".repeat(MAX_JSON_FRAME_BYTES - 2);
    let mut wire = Vec::new();
    write_json_frame(&mut wire, &body).unwrap();
    assert_eq!(wire.len(), MAX_JSON_FRAME_BYTES + 4);
    assert!(read_json_frame::<String>(&mut wire.as_slice()).unwrap() == body);

    wire.clear();
    body.replace_range(..1, "\n");
    assert!(matches!(
        write_json_frame(&mut wire, &body),
        Err(FrameError::Size(WireValidationError::FrameTooLarge))
    ));
    assert!(wire.is_empty());
}
