use std::fmt;

use serde::{Deserialize, Serialize};

pub const TAG_PTY_DATA: u8 = 0x01;
pub const TAG_PTY_STREAM_POLL: u8 = 0x02;
pub const TAG_PTY_STREAM_ACK: u8 = 0x03;
pub const TAG_AI_STREAM: u8 = 0x04;

pub const KIND_DATA: u8 = 1;
pub const KIND_EXIT: u8 = 2;
pub const KIND_FAILED: u8 = 3;
pub const KIND_SYNC: u8 = 4;

pub const FRAME_HEADER_LEN: usize = 9;
pub const DATA_PREFIX_LEN: usize = 8;
pub const MAX_FRAME_PAYLOAD: usize = 64 * 1024;
pub const RESPONSE_CAP: usize = 1024 * 1024;

pub const REQUEST_HEADER_LEN: usize = 12;
pub const ACK_ENTRY_LEN: usize = 12;
pub const MAX_ACKS_PER_REQUEST: usize = 256;
pub const MAX_REQUEST_LEN: usize = REQUEST_HEADER_LEN + MAX_ACKS_PER_REQUEST * ACK_ENTRY_LEN;

pub const AI_STREAM_HEADER_LEN: usize = 10;
pub const AI_STREAM_MAX_CHUNK_BYTES: usize = 64 * 1024;

pub const AI_KIND_HEADERS: u8 = 0;
pub const AI_KIND_BODY: u8 = 1;
pub const AI_KIND_END: u8 = 2;
pub const AI_KIND_ERROR: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyAck {
    pub id: u32,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyStreamRequest {
    pub token: u64,
    pub acks: Vec<PtyAck>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PtyFrameKind {
    Data,
    Exit,
    Failed,
    Sync,
}

impl PtyFrameKind {
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            KIND_DATA => Some(Self::Data),
            KIND_EXIT => Some(Self::Exit),
            KIND_FAILED => Some(Self::Failed),
            KIND_SYNC => Some(Self::Sync),
            _ => None,
        }
    }

    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Data => KIND_DATA,
            Self::Exit => KIND_EXIT,
            Self::Failed => KIND_FAILED,
            Self::Sync => KIND_SYNC,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyFrameHeader {
    pub id: u32,
    pub kind: PtyFrameKind,
    pub payload_len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyFrame<'a> {
    Data {
        id: u32,
        offset: u64,
        payload: &'a [u8],
    },
    Exit {
        id: u32,
        code: i32,
    },
    Failed {
        id: u32,
        reason: &'a str,
    },
    Sync {
        id: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OwnedPtyFrame {
    Data {
        id: u32,
        offset: u64,
        bytes: Vec<u8>,
    },
    Exit {
        id: u32,
        code: i32,
    },
    Failed {
        id: u32,
        reason: String,
    },
    Sync {
        id: u32,
    },
}

impl PtyFrame<'_> {
    pub fn into_owned(self) -> OwnedPtyFrame {
        match self {
            Self::Data {
                id,
                offset,
                payload,
            } => OwnedPtyFrame::Data {
                id,
                offset,
                bytes: payload.to_vec(),
            },
            Self::Exit { id, code } => OwnedPtyFrame::Exit { id, code },
            Self::Failed { id, reason } => OwnedPtyFrame::Failed {
                id,
                reason: reason.to_owned(),
            },
            Self::Sync { id } => OwnedPtyFrame::Sync { id },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiStreamPacketKind {
    Headers,
    Body,
    End,
    Error,
}

impl AiStreamPacketKind {
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            AI_KIND_HEADERS => Some(Self::Headers),
            AI_KIND_BODY => Some(Self::Body),
            AI_KIND_END => Some(Self::End),
            AI_KIND_ERROR => Some(Self::Error),
            _ => None,
        }
    }

    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Headers => AI_KIND_HEADERS,
            Self::Body => AI_KIND_BODY,
            Self::End => AI_KIND_END,
            Self::Error => AI_KIND_ERROR,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiStreamPacket<'a> {
    pub req_id: u64,
    pub kind: AiStreamPacketKind,
    pub payload: &'a [u8],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedAiStreamPacket {
    pub req_id: u64,
    pub kind: AiStreamPacketKind,
    pub payload: Vec<u8>,
}

impl AiStreamPacket<'_> {
    pub fn into_owned(self) -> OwnedAiStreamPacket {
        OwnedAiStreamPacket {
            req_id: self.req_id,
            kind: self.kind,
            payload: self.payload.to_vec(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireError {
    Truncated,
    TooManyAcks,
    LengthMismatch,
    InvalidTag(u8),
    UnknownKind(u8),
    EmptyDataFrame,
    PayloadTooLarge,
    BadUtf8,
}

impl WireError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Truncated => "frame is shorter than expected",
            Self::TooManyAcks => "request carries too many acknowledgements",
            Self::LengthMismatch => "payload length does not match frame format",
            Self::InvalidTag(_) => "unexpected binary frame tag",
            Self::UnknownKind(_) => "unknown frame kind",
            Self::EmptyDataFrame => "data frame carries no bytes",
            Self::PayloadTooLarge => "payload exceeds wire limit",
            Self::BadUtf8 => "UTF-8 payload is invalid",
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for WireError {}

pub fn decode_pty_request(body: &[u8]) -> Result<PtyStreamRequest, WireError> {
    let Some((header, entries)) = body.split_at_checked(REQUEST_HEADER_LEN) else {
        return Err(WireError::Truncated);
    };
    let token = u64::from_le_bytes(header[..8].try_into().expect("8-byte slice"));
    let count = u32::from_le_bytes(header[8..].try_into().expect("4-byte slice")) as usize;
    if count > MAX_ACKS_PER_REQUEST {
        return Err(WireError::TooManyAcks);
    }
    if entries.len() != count * ACK_ENTRY_LEN {
        return Err(WireError::LengthMismatch);
    }
    let acks = entries
        .as_chunks::<ACK_ENTRY_LEN>()
        .0
        .iter()
        .map(|entry| PtyAck {
            id: u32::from_le_bytes(entry[..4].try_into().expect("4-byte slice")),
            bytes: u64::from_le_bytes(entry[4..].try_into().expect("8-byte slice")),
        })
        .collect();
    Ok(PtyStreamRequest { token, acks })
}

pub fn encode_pty_request(token: u64, acks: &[PtyAck]) -> Result<Vec<u8>, WireError> {
    if acks.len() > MAX_ACKS_PER_REQUEST {
        return Err(WireError::TooManyAcks);
    }
    let mut body = Vec::with_capacity(REQUEST_HEADER_LEN + acks.len() * ACK_ENTRY_LEN);
    body.extend_from_slice(&token.to_le_bytes());
    body.extend_from_slice(&(acks.len() as u32).to_le_bytes());
    for ack in acks {
        body.extend_from_slice(&ack.id.to_le_bytes());
        body.extend_from_slice(&ack.bytes.to_le_bytes());
    }
    Ok(body)
}

pub fn decode_pty_frame_header(bytes: &[u8]) -> Result<PtyFrameHeader, WireError> {
    if bytes.len() < FRAME_HEADER_LEN {
        return Err(WireError::Truncated);
    }
    let id = u32::from_le_bytes(bytes[..4].try_into().expect("4-byte slice"));
    let kind_byte = bytes[4];
    let kind = PtyFrameKind::from_byte(kind_byte).ok_or(WireError::UnknownKind(kind_byte))?;
    let payload_len = u32::from_le_bytes(bytes[5..9].try_into().expect("4-byte slice"));
    Ok(PtyFrameHeader {
        id,
        kind,
        payload_len,
    })
}

pub fn encode_pty_frame(frame: &PtyFrame<'_>, out: &mut Vec<u8>) -> Result<(), WireError> {
    match frame {
        PtyFrame::Data {
            id,
            offset,
            payload,
        } => {
            if payload.is_empty() {
                return Err(WireError::EmptyDataFrame);
            }
            if payload.len() > MAX_FRAME_PAYLOAD {
                return Err(WireError::PayloadTooLarge);
            }
            let total_len = (DATA_PREFIX_LEN + payload.len()) as u32;
            out.reserve(FRAME_HEADER_LEN + total_len as usize);
            out.extend_from_slice(&id.to_le_bytes());
            out.push(KIND_DATA);
            out.extend_from_slice(&total_len.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(payload);
        }
        PtyFrame::Exit { id, code } => {
            out.reserve(FRAME_HEADER_LEN + 4);
            out.extend_from_slice(&id.to_le_bytes());
            out.push(KIND_EXIT);
            out.extend_from_slice(&4u32.to_le_bytes());
            out.extend_from_slice(&code.to_le_bytes());
        }
        PtyFrame::Failed { id, reason } => {
            let len = u32::try_from(reason.len()).map_err(|_| WireError::PayloadTooLarge)?;
            out.reserve(FRAME_HEADER_LEN + reason.len());
            out.extend_from_slice(&id.to_le_bytes());
            out.push(KIND_FAILED);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(reason.as_bytes());
        }
        PtyFrame::Sync { id } => {
            out.reserve(FRAME_HEADER_LEN);
            out.extend_from_slice(&id.to_le_bytes());
            out.push(KIND_SYNC);
            out.extend_from_slice(&0u32.to_le_bytes());
        }
    }
    Ok(())
}

pub fn decode_pty_frames(mut body: &[u8]) -> Result<Vec<PtyFrame<'_>>, WireError> {
    let mut frames = Vec::new();
    while !body.is_empty() {
        let Some((header_bytes, rest)) = body.split_at_checked(FRAME_HEADER_LEN) else {
            return Err(WireError::Truncated);
        };
        let header = decode_pty_frame_header(header_bytes)?;
        let len = header.payload_len as usize;
        let Some((payload, remaining)) = rest.split_at_checked(len) else {
            return Err(WireError::Truncated);
        };
        body = remaining;
        match header.kind {
            PtyFrameKind::Data => {
                let Some((offset_bytes, data)) = payload.split_at_checked(DATA_PREFIX_LEN) else {
                    return Err(WireError::Truncated);
                };
                if data.is_empty() {
                    return Err(WireError::EmptyDataFrame);
                }
                let offset = u64::from_le_bytes(offset_bytes.try_into().expect("8-byte slice"));
                frames.push(PtyFrame::Data {
                    id: header.id,
                    offset,
                    payload: data,
                });
            }
            PtyFrameKind::Exit => {
                let code_bytes: [u8; 4] = payload.try_into().map_err(|_| WireError::LengthMismatch)?;
                frames.push(PtyFrame::Exit {
                    id: header.id,
                    code: i32::from_le_bytes(code_bytes),
                });
            }
            PtyFrameKind::Failed => {
                let reason = std::str::from_utf8(payload).map_err(|_| WireError::BadUtf8)?;
                frames.push(PtyFrame::Failed {
                    id: header.id,
                    reason,
                });
            }
            PtyFrameKind::Sync => {
                if !payload.is_empty() {
                    return Err(WireError::LengthMismatch);
                }
                frames.push(PtyFrame::Sync { id: header.id });
            }
        }
    }
    Ok(frames)
}

pub fn encode_ws_pty_data(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(TAG_PTY_DATA);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn decode_ws_pty_data(frame: &[u8]) -> Result<(u32, &[u8]), WireError> {
    if frame.is_empty() {
        return Err(WireError::Truncated);
    }
    if frame[0] != TAG_PTY_DATA {
        return Err(WireError::InvalidTag(frame[0]));
    }
    if frame.len() < 5 {
        return Err(WireError::Truncated);
    }
    let id = u32::from_le_bytes(frame[1..5].try_into().expect("4-byte slice"));
    Ok((id, &frame[5..]))
}

pub fn encode_ws_stream_response(req: u32, status: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.push(TAG_PTY_STREAM_POLL);
    out.extend_from_slice(&req.to_le_bytes());
    out.extend_from_slice(&status.to_le_bytes());
    out.extend_from_slice(body);
    out
}

pub fn decode_ws_stream_response(frame: &[u8]) -> Result<(u32, u16, &[u8]), WireError> {
    if frame.is_empty() {
        return Err(WireError::Truncated);
    }
    if frame[0] != TAG_PTY_STREAM_POLL {
        return Err(WireError::InvalidTag(frame[0]));
    }
    if frame.len() < 7 {
        return Err(WireError::Truncated);
    }
    let req = u32::from_le_bytes(frame[1..5].try_into().expect("4-byte slice"));
    let status = u16::from_le_bytes(frame[5..7].try_into().expect("2-byte slice"));
    Ok((req, status, &frame[7..]))
}

/// Decodes a WebSocket AI HTTP stream packet: `[0x04][u64 LE req_id][kind][payload]`.
pub fn decode_ai_stream_packet(frame: &[u8]) -> Result<AiStreamPacket<'_>, WireError> {
    if frame.is_empty() {
        return Err(WireError::Truncated);
    }
    if frame[0] != TAG_AI_STREAM {
        return Err(WireError::InvalidTag(frame[0]));
    }
    if frame.len() < AI_STREAM_HEADER_LEN {
        return Err(WireError::Truncated);
    }
    let req_id = u64::from_le_bytes(frame[1..9].try_into().expect("8-byte slice"));
    let kind_byte = frame[9];
    let kind = AiStreamPacketKind::from_byte(kind_byte).ok_or(WireError::UnknownKind(kind_byte))?;
    let payload = &frame[AI_STREAM_HEADER_LEN..];
    validate_ai_stream_payload(kind, payload)?;
    Ok(AiStreamPacket {
        req_id,
        kind,
        payload,
    })
}

pub fn encode_ai_stream_packet(
    req_id: u64,
    kind: AiStreamPacketKind,
    payload: &[u8],
) -> Result<Vec<u8>, WireError> {
    validate_ai_stream_payload(kind, payload)?;
    let mut out = Vec::with_capacity(AI_STREAM_HEADER_LEN + payload.len());
    out.push(TAG_AI_STREAM);
    out.extend_from_slice(&req_id.to_le_bytes());
    out.push(kind.to_byte());
    out.extend_from_slice(payload);
    Ok(out)
}

fn validate_ai_stream_payload(kind: AiStreamPacketKind, payload: &[u8]) -> Result<(), WireError> {
    match kind {
        AiStreamPacketKind::Headers | AiStreamPacketKind::Error => {
            std::str::from_utf8(payload).map_err(|_| WireError::BadUtf8)?;
        }
        AiStreamPacketKind::Body => {
            if payload.is_empty() {
                return Err(WireError::EmptyDataFrame);
            }
            if payload.len() > AI_STREAM_MAX_CHUNK_BYTES {
                return Err(WireError::PayloadTooLarge);
            }
        }
        AiStreamPacketKind::End => {
            if !payload.is_empty() {
                return Err(WireError::LengthMismatch);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_request_round_trips() {
        let acks = [
            PtyAck { id: 1, bytes: 0 },
            PtyAck {
                id: u32::MAX,
                bytes: u64::MAX,
            },
            PtyAck { id: 9, bytes: 8192 },
        ];
        let body = encode_pty_request(0xDEAD_BEEF_0123_4567, &acks).unwrap();
        assert_eq!(body.len(), REQUEST_HEADER_LEN + 3 * ACK_ENTRY_LEN);
        let decoded = decode_pty_request(&body).unwrap();
        assert_eq!(decoded.token, 0xDEAD_BEEF_0123_4567);
        assert_eq!(decoded.acks, acks);
    }

    #[test]
    fn pty_request_rejects_truncation_and_overflow() {
        let body = encode_pty_request(7, &[PtyAck { id: 2, bytes: 10 }]).unwrap();
        for len in 0..REQUEST_HEADER_LEN {
            assert_eq!(decode_pty_request(&body[..len]), Err(WireError::Truncated));
        }
        assert_eq!(
            decode_pty_request(&body[..body.len() - 1]),
            Err(WireError::LengthMismatch)
        );
        let mut too_many = body.clone();
        too_many[8..12].copy_from_slice(&(MAX_ACKS_PER_REQUEST as u32 + 1).to_le_bytes());
        assert_eq!(decode_pty_request(&too_many), Err(WireError::TooManyAcks));

        let acks = vec![PtyAck { id: 1, bytes: 1 }; MAX_ACKS_PER_REQUEST + 1];
        assert_eq!(encode_pty_request(1, &acks), Err(WireError::TooManyAcks));
    }

    #[test]
    fn pty_frames_round_trip_and_reject_malformed() {
        let mut buf = Vec::new();
        encode_pty_frame(
            &PtyFrame::Data {
                id: 3,
                offset: 128,
                payload: b"hello",
            },
            &mut buf,
        )
        .unwrap();
        encode_pty_frame(&PtyFrame::Sync { id: 3 }, &mut buf).unwrap();
        encode_pty_frame(
            &PtyFrame::Failed {
                id: 4,
                reason: "reader failed",
            },
            &mut buf,
        )
        .unwrap();
        encode_pty_frame(&PtyFrame::Exit { id: 3, code: -1 }, &mut buf).unwrap();

        let frames = decode_pty_frames(&buf).unwrap();
        assert_eq!(
            frames,
            vec![
                PtyFrame::Data {
                    id: 3,
                    offset: 128,
                    payload: b"hello",
                },
                PtyFrame::Sync { id: 3 },
                PtyFrame::Failed {
                    id: 4,
                    reason: "reader failed",
                },
                PtyFrame::Exit { id: 3, code: -1 },
            ]
        );

        for len in 1..buf.len() {
            if len == 22 || len == 31 || len == 53 {
                continue;
            }
            assert!(decode_pty_frames(&buf[..len]).is_err(), "prefix {len}");
        }

        let mut empty_data = Vec::new();
        empty_data.extend_from_slice(&1u32.to_le_bytes());
        empty_data.push(KIND_DATA);
        empty_data.extend_from_slice(&(DATA_PREFIX_LEN as u32).to_le_bytes());
        empty_data.extend_from_slice(&0u64.to_le_bytes());
        assert_eq!(decode_pty_frames(&empty_data), Err(WireError::EmptyDataFrame));

        let mut bad_exit = Vec::new();
        bad_exit.extend_from_slice(&1u32.to_le_bytes());
        bad_exit.push(KIND_EXIT);
        bad_exit.extend_from_slice(&2u32.to_le_bytes());
        bad_exit.extend_from_slice(&[0, 1]);
        assert_eq!(decode_pty_frames(&bad_exit), Err(WireError::LengthMismatch));

        let mut bad_utf8 = Vec::new();
        bad_utf8.extend_from_slice(&1u32.to_le_bytes());
        bad_utf8.push(KIND_FAILED);
        bad_utf8.extend_from_slice(&2u32.to_le_bytes());
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(decode_pty_frames(&bad_utf8), Err(WireError::BadUtf8));

        let mut bad_sync = Vec::new();
        bad_sync.extend_from_slice(&1u32.to_le_bytes());
        bad_sync.push(KIND_SYNC);
        bad_sync.extend_from_slice(&1u32.to_le_bytes());
        bad_sync.push(0);
        assert_eq!(decode_pty_frames(&bad_sync), Err(WireError::LengthMismatch));
    }

    #[test]
    fn ws_pty_and_stream_envelopes_round_trip() {
        let pty = encode_ws_pty_data(42, b"ls\r");
        assert_eq!(decode_ws_pty_data(&pty), Ok((42, &b"ls\r"[..])));
        assert_eq!(decode_ws_pty_data(&[]), Err(WireError::Truncated));
        assert_eq!(decode_ws_pty_data(&[0x02, 1, 2, 3, 4]), Err(WireError::InvalidTag(0x02)));

        let resp = encode_ws_stream_response(9, 200, b"abc");
        assert_eq!(decode_ws_stream_response(&resp), Ok((9, 200, &b"abc"[..])));
        assert_eq!(decode_ws_stream_response(&resp[..6]), Err(WireError::Truncated));
    }

    #[test]
    fn ai_stream_packet_round_trips_all_kinds() {
        let req_id = 0x0102_0304_0506_0708;

        let headers_json = br#"{"status":200,"headers":{"content-type":"text/event-stream"}}"#;
        let headers = encode_ai_stream_packet(req_id, AiStreamPacketKind::Headers, headers_json).unwrap();
        assert_eq!(headers[0], TAG_AI_STREAM);
        assert_eq!(&headers[1..9], &req_id.to_le_bytes());
        assert_eq!(headers[9], AI_KIND_HEADERS);
        let decoded = decode_ai_stream_packet(&headers).unwrap();
        assert_eq!(decoded.req_id, req_id);
        assert_eq!(decoded.kind, AiStreamPacketKind::Headers);
        assert_eq!(decoded.payload, headers_json);

        let body = encode_ai_stream_packet(req_id, AiStreamPacketKind::Body, b"data: hi\n\n").unwrap();
        let decoded = decode_ai_stream_packet(&body).unwrap();
        assert_eq!(decoded.kind, AiStreamPacketKind::Body);
        assert_eq!(decoded.payload, b"data: hi\n\n");

        let end = encode_ai_stream_packet(req_id, AiStreamPacketKind::End, b"").unwrap();
        assert_eq!(end.len(), AI_STREAM_HEADER_LEN);
        let decoded = decode_ai_stream_packet(&end).unwrap();
        assert_eq!(decoded.kind, AiStreamPacketKind::End);
        assert!(decoded.payload.is_empty());

        let err = encode_ai_stream_packet(req_id, AiStreamPacketKind::Error, b"upstream reset").unwrap();
        let decoded = decode_ai_stream_packet(&err).unwrap();
        assert_eq!(decoded.kind, AiStreamPacketKind::Error);
        assert_eq!(decoded.payload, b"upstream reset");
    }

    #[test]
    fn ai_stream_packet_rejects_truncation_bad_tag_kind_and_bounds() {
        assert_eq!(decode_ai_stream_packet(&[]), Err(WireError::Truncated));
        assert_eq!(
            decode_ai_stream_packet(&[TAG_AI_STREAM, 1, 2, 3, 4, 5, 6, 7, 8]),
            Err(WireError::Truncated)
        );
        assert_eq!(
            decode_ai_stream_packet(&[0x01, 0, 0, 0, 0, 0, 0, 0, 0, AI_KIND_END]),
            Err(WireError::InvalidTag(0x01))
        );
        assert_eq!(
            decode_ai_stream_packet(&[TAG_AI_STREAM, 0, 0, 0, 0, 0, 0, 0, 0, 99]),
            Err(WireError::UnknownKind(99))
        );
        assert_eq!(
            decode_ai_stream_packet(&[TAG_AI_STREAM, 1, 0, 0, 0, 0, 0, 0, 0, AI_KIND_BODY]),
            Err(WireError::EmptyDataFrame)
        );
        assert_eq!(
            decode_ai_stream_packet(&[TAG_AI_STREAM, 1, 0, 0, 0, 0, 0, 0, 0, AI_KIND_END, 0]),
            Err(WireError::LengthMismatch)
        );
        assert_eq!(
            decode_ai_stream_packet(&[TAG_AI_STREAM, 1, 0, 0, 0, 0, 0, 0, 0, AI_KIND_ERROR, 0xff]),
            Err(WireError::BadUtf8)
        );

        let oversized = vec![b'a'; AI_STREAM_MAX_CHUNK_BYTES + 1];
        assert_eq!(
            encode_ai_stream_packet(1, AiStreamPacketKind::Body, &oversized),
            Err(WireError::PayloadTooLarge)
        );
    }
}
