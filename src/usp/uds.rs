//! TR-369 Unix domain socket MTP framing.
//!
//! Frame format: `[0x5f, 0x55, 0x53, 0x50]` (`_USP`), big-endian `u32` payload
//! length, followed by repeated `(type: u8, len: u32 BE, value)` TLVs.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

const SYNC: [u8; 4] = [0x5f, 0x55, 0x53, 0x50];
pub const HANDSHAKE: u8 = 1;
pub const ERROR: u8 = 2;
pub const RECORD: u8 = 3;

/// Maximum frame payload accepted from or sent to the Broker (64 KiB).
pub const MAX_FRAME: usize = 64 * 1024;

pub fn encode(tlvs: &[(u8, &[u8])]) -> Vec<u8> {
    let len: usize = tlvs.iter().map(|(_, v)| 5 + v.len()).sum();
    let mut out = Vec::with_capacity(8 + len);
    out.extend_from_slice(&SYNC);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    for (t, v) in tlvs {
        out.push(*t);
        out.extend_from_slice(&(v.len() as u32).to_be_bytes());
        out.extend_from_slice(v);
    }
    out
}

pub fn send(s: &mut UnixStream, tlvs: &[(u8, &[u8])]) -> io::Result<()> {
    s.write_all(&encode(tlvs))
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Reads one frame and returns its TLVs, resynchronizing across bytes before `_USP`.
pub fn recv(s: &mut impl Read) -> io::Result<Vec<(u8, Vec<u8>)>> {
    let mut matched = 0usize;
    let mut b = [0u8; 1];
    while matched < SYNC.len() {
        s.read_exact(&mut b)?;
        matched = if b[0] == SYNC[matched] {
            matched + 1
        } else {
            usize::from(b[0] == SYNC[0])
        };
    }
    let mut len_buf = [0u8; 4];
    s.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if !(5..=MAX_FRAME).contains(&len) {
        return Err(bad("UDS frame length out of range"));
    }
    let mut payload = vec![0u8; len];
    s.read_exact(&mut payload)?;
    let mut out = Vec::new();
    let mut p = &payload[..];
    while !p.is_empty() {
        if p.len() < 5 {
            return Err(bad("UDS TLV truncated"));
        }
        let t = p[0];
        let n = u32::from_be_bytes([p[1], p[2], p[3], p[4]]) as usize;
        let v = p.get(5..5 + n).ok_or_else(|| bad("UDS TLV truncated"))?;
        out.push((t, v.to_vec()));
        p = &p[5 + n..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_resync() {
        let mut wire = vec![0x01, 0x5f, 0x5f];
        wire.extend(encode(&[(HANDSHAKE, b"os::dot1os-ui")]));
        wire.extend(encode(&[(RECORD, &[1, 2, 3, 4])]));
        let mut r = &wire[..];
        assert_eq!(
            recv(&mut r).unwrap(),
            vec![(HANDSHAKE, b"os::dot1os-ui".to_vec())]
        );
        assert_eq!(recv(&mut r).unwrap(), vec![(RECORD, vec![1, 2, 3, 4])]);
    }

    #[test]
    fn rejects_oversized_and_truncated() {
        let mut bad_len = SYNC.to_vec();
        bad_len.extend_from_slice(&(MAX_FRAME as u32 + 1).to_be_bytes());
        assert!(recv(&mut &bad_len[..]).is_err());

        let mut trunc = SYNC.to_vec();
        trunc.extend_from_slice(&6u32.to_be_bytes());
        trunc.extend_from_slice(&[RECORD, 0, 0, 0, 10, 0]);
        assert!(recv(&mut &trunc[..]).is_err());
    }
}
