use phantom_protocol::fuzzy::FuzzyMatcher;
use phantom_protocol::osc;
use phantom_protocol::path;
use phantom_protocol::wire;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn protocol_version() -> String {
    phantom_protocol::PROTOCOL_VERSION.to_owned()
}

#[wasm_bindgen]
pub fn decode_ai_stream_packet(frame: &[u8]) -> Result<String, String> {
    let packet = wire::decode_ai_stream_packet(frame)
        .map_err(|err| err.to_string())?
        .into_owned();
    serde_json::to_string(&packet).map_err(|err| err.to_string())
}

#[wasm_bindgen]
pub fn decode_pty_frames(body: &[u8]) -> Result<String, String> {
    let frames: Vec<wire::OwnedPtyFrame> = wire::decode_pty_frames(body)
        .map_err(|err| err.to_string())?
        .into_iter()
        .map(wire::PtyFrame::into_owned)
        .collect();
    serde_json::to_string(&frames).map_err(|err| err.to_string())
}

#[wasm_bindgen]
pub fn parse_osc7_cwd(uri: &str, is_windows: bool) -> Option<String> {
    osc::parse_osc7_cwd_for_platform(uri, is_windows)
}

#[wasm_bindgen]
pub fn validate_osc52(payload: &str) -> Option<String> {
    osc::parse_osc52_clipboard(payload)
}

#[wasm_bindgen]
pub fn parse_osc133(payload: &str) -> Option<String> {
    let event = osc::parse_osc133(payload)?;
    serde_json::to_string(&event).ok()
}

#[wasm_bindgen]
pub fn parse_osc777_agent(payload: &str) -> Option<String> {
    let event = osc::parse_osc777_agent(payload)?;
    serde_json::to_string(&event).ok()
}

#[wasm_bindgen]
pub fn normalize_path(input: &str) -> String {
    path::normalize_path(input)
}

#[wasm_bindgen]
pub fn is_secret_path(input: &str) -> bool {
    path::is_secret_path(input)
}

#[wasm_bindgen]
pub fn is_write_blocked(input: &str) -> bool {
    path::is_write_blocked(input)
}

#[wasm_bindgen]
pub fn fuzzy_score_paths(query: &str, paths_json: &str, limit: usize) -> Result<String, String> {
    let paths: Vec<String> =
        serde_json::from_str(paths_json).map_err(|err| format!("invalid paths JSON: {err}"))?;
    let mut matcher = FuzzyMatcher::new();
    let hits = matcher.rank_paths(query, &paths, limit);
    serde_json::to_string(&hits).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use phantom_protocol::fuzzy::FuzzyMatch;
    use phantom_protocol::osc::{Osc133Event, Osc777AgentEvent, Osc777AgentKind};
    use phantom_protocol::wire::{
        encode_ai_stream_packet, encode_pty_frame, AiStreamPacketKind, OwnedAiStreamPacket,
        OwnedPtyFrame, PtyFrame,
    };

    #[test]
    fn exposes_protocol_version() {
        assert_eq!(protocol_version(), phantom_protocol::PROTOCOL_VERSION);
    }

    #[test]
    fn decodes_ai_stream_packets_to_json() {
        let frame = encode_ai_stream_packet(42, AiStreamPacketKind::Body, b"hello").unwrap();
        let json = decode_ai_stream_packet(&frame).unwrap();
        let decoded: OwnedAiStreamPacket = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.req_id, 42);
        assert_eq!(decoded.kind, AiStreamPacketKind::Body);
        assert_eq!(decoded.payload, b"hello");

        assert!(decode_ai_stream_packet(&[0x04, 1, 2]).is_err());
    }

    #[test]
    fn decodes_pty_frames_to_json() {
        let mut body = Vec::new();
        encode_pty_frame(
            &PtyFrame::Data {
                id: 7,
                offset: 12,
                payload: b"abc",
            },
            &mut body,
        )
        .unwrap();
        encode_pty_frame(&PtyFrame::Sync { id: 7 }, &mut body).unwrap();
        let json = decode_pty_frames(&body).unwrap();
        let frames: Vec<OwnedPtyFrame> = serde_json::from_str(&json).unwrap();
        assert_eq!(
            frames,
            vec![
                OwnedPtyFrame::Data {
                    id: 7,
                    offset: 12,
                    bytes: b"abc".to_vec(),
                },
                OwnedPtyFrame::Sync { id: 7 },
            ]
        );
    }

    #[test]
    fn wraps_osc_parsers_cleanly() {
        assert_eq!(
            parse_osc7_cwd("file:///C:/Users/me/app", false),
            Some("C:/Users/me/app".to_owned())
        );
        assert_eq!(
            parse_osc7_cwd("file:///c/Users/me/app", true),
            Some("C:/Users/me/app".to_owned())
        );
        assert_eq!(validate_osc52("c;SGVsbG8="), Some("Hello".to_owned()));
        assert_eq!(validate_osc52("c;?"), None);
        assert_eq!(validate_osc52("p;SGVsbG8="), None);

        let osc133_json = parse_osc133("D;0").unwrap();
        let osc133: Osc133Event = serde_json::from_str(&osc133_json).unwrap();
        assert_eq!(osc133, Osc133Event::CommandEnd { exit_code: Some(0) });
        assert_eq!(parse_osc133("Z;1"), None);

        let osc777_json = parse_osc777_agent("notify;Terax;codex;attention").unwrap();
        let osc777: Osc777AgentEvent = serde_json::from_str(&osc777_json).unwrap();
        assert_eq!(
            osc777,
            Osc777AgentEvent {
                agent: "codex".to_owned(),
                event: Osc777AgentKind::Attention,
            }
        );
        assert_eq!(parse_osc777_agent("notify;Terax;unknown;attention"), None);
    }

    #[test]
    fn wraps_path_safety_and_fuzzy_ranking() {
        assert_eq!(
            normalize_path("\\\\server\\share\\a\\..\\b"),
            "//server/share/b"
        );
        assert!(is_secret_path("/home/me/.env.local"));
        assert!(is_secret_path("C:\\Users\\me\\.ssh\\id_rsa"));
        assert!(!is_secret_path("/home/me/src/main.rs"));
        assert!(is_write_blocked("C:\\Windows\\System32\\cmd.exe"));
        assert!(!is_write_blocked("/home/me/src/main.rs"));

        let paths_json = serde_json::to_string(&[
            "src/features/editor/lib/indent.ts",
            "crates/phantom-protocol/src/wire.rs",
            "src/features/terminal/lib/ptyWire.ts",
        ])
        .unwrap();
        let hits_json = fuzzy_score_paths("wire.rs", &paths_json, 5).unwrap();
        let hits: Vec<FuzzyMatch> = serde_json::from_str(&hits_json).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].index, 1);

        assert!(fuzzy_score_paths("wire", "not-json", 5).is_err());
    }
}
