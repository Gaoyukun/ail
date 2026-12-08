mod codec;
mod effect;
mod error;
pub mod fam;
mod http;
mod join;
mod link;
mod msg;
mod registry;
mod tls;
mod transport;
mod ws;

pub use codec::{Decoded, Decoder, Frame, encode};
pub use effect::{EffectLedger, Outcome};
pub use error::{
    CAPABILITY_NOT_NEGOTIATED, CLIENT_UNKNOWN, ErrBody, LINK_CLOSED, LINK_DIAL_FAILED, LINK_TIMEOUT,
    NOT_IMPLEMENTED, PROTO_DECODE_ERROR, PROTO_FRAME_TOO_LARGE, PROTO_HANDSHAKE_REQUIRED,
    PROTO_UNKNOWN_MESSAGE, PROTO_UNMATCHED_RESPONSE, PROTO_VERSION_UNSUPPORTED, ProtoError,
};
pub use fam::link::{Bye, HarnessInfo, Hello, ProtoRange, Welcome};
pub use fam::project::{
    Checkout, ClientConfig, ConfigPush, Placement, WorktreeAdd, WorktreeAdded, WorktreeDiscard,
    WorktreeInspect, WorktreeInspected, WorktreeLand, WorktreeLanded,
};
pub use http::{JsonResponse, get_json, get_to, post_json, put_bytes};
pub use join::{
    JOIN_CODE_INVALID, JoinCode, PAIR_PATH, PairRequest, PairResponse, valid_client_name,
};
pub use link::{
    Inbound, Incoming, Link, LinkConfig, Request, accept, connect, negotiate, offered_range,
};
pub use msg::{EFFECT_ID, Empty, Msg};
pub use registry::{
    CAPABILITIES, Dir, FAMILIES, FRAME_MAX_BYTES, Kind, MsgType, PROTO_MAX, PROTO_MIN,
    PROTOCOL_VERSION, Side, lookup, types,
};
pub use tls::{
    DESK_SERVER_NAME, Identity, JOIN_FINGERPRINT_MISMATCH, PinnedCa, TLS_CONFIG, cert_from_pem,
    client_config, fingerprint, hex, key_from_pem, pairing_config, server_config, server_name,
    sha256_hex,
};
pub use transport::{DialTarget, Dialer, FrameSink, FrameStream, MemTransport, Transport};
pub use ws::{LINK_PATH, WsDialer, WsTransport, ws_accept_key};
