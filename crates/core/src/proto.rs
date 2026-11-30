//! Minimal protobuf wire-format reader.
//!
//! NTQQ stores message bodies as protobuf without a published schema, and the
//! blobs sometimes carry trailing bytes or unusual field shapes. This decoder
//! therefore never fails hard: it returns everything it could read and flags
//! whether it had to stop early.

#[derive(Debug, Clone, PartialEq)]
pub enum WireValue {
    Varint(i64),
    Fixed32(u32),
    Fixed64(u64),
    Bytes(Vec<u8>),
}

impl WireValue {
    /// Payload of a length-delimited value; `None` for the numeric kinds.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            WireValue::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Message {
    fields: Vec<(u32, WireValue)>,
    /// `true` when decoding stopped before the end of the buffer.
    pub truncated: bool,
}

fn read_varint(buf: &[u8], i: &mut usize) -> Option<u64> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    loop {
        let b = *buf.get(*i)?;
        *i += 1;
        result |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

impl Message {
    pub fn decode(buf: &[u8]) -> Message {
        let mut m = Message::default();
        let mut i = 0usize;
        while i < buf.len() {
            let Some(key) = read_varint(buf, &mut i) else {
                m.truncated = true;
                break;
            };
            let (no, wt) = (key >> 3, key & 7);
            if no == 0 || no > (1 << 29) - 1 {
                m.truncated = true;
                break;
            }
            let value = match wt {
                0 => read_varint(buf, &mut i).map(|u| WireValue::Varint(u as i64)),
                1 => buf.get(i..i + 8).map(|s| {
                    i += 8;
                    WireValue::Fixed64(u64::from_le_bytes(s.try_into().unwrap()))
                }),
                2 => read_varint(buf, &mut i).and_then(|len| {
                    let len = len as usize;
                    buf.get(i..i.checked_add(len)?).map(|s| {
                        i += len;
                        WireValue::Bytes(s.to_vec())
                    })
                }),
                5 => buf.get(i..i + 4).map(|s| {
                    i += 4;
                    WireValue::Fixed32(u32::from_le_bytes(s.try_into().unwrap()))
                }),
                _ => None,
            };
            match value {
                Some(v) => m.fields.push((no as u32, v)),
                None => {
                    m.truncated = true;
                    break;
                }
            }
        }
        m
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &(u32, WireValue)> {
        self.fields.iter()
    }

    pub fn get(&self, no: u32) -> Option<&WireValue> {
        self.fields.iter().find(|(n, _)| *n == no).map(|(_, v)| v)
    }

    pub fn all(&self, no: u32) -> impl Iterator<Item = &WireValue> {
        self.fields.iter().filter(move |(n, _)| *n == no).map(|(_, v)| v)
    }

    pub fn varint(&self, no: u32) -> Option<i64> {
        match self.get(no)? {
            WireValue::Varint(v) => Some(*v),
            _ => None,
        }
    }

    pub fn bytes(&self, no: u32) -> Option<&[u8]> {
        match self.get(no)? {
            WireValue::Bytes(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// Field `no` as UTF-8 text; invalid sequences are replaced.
    pub fn text(&self, no: u32) -> Option<String> {
        let raw = self.bytes(no)?;
        let s = String::from_utf8_lossy(raw);
        let trimmed = s.trim_end_matches('\0').trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    /// Field `no` decoded again as an embedded message.
    pub fn sub(&self, no: u32) -> Option<Message> {
        self.bytes(no).map(Message::decode)
    }
}

/// Encoding helpers used by unit tests and fixture builders.
#[cfg(any(test, feature = "test-util"))]
pub mod encode {
    use super::WireValue;

    pub fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
    }

    fn key(no: u32, wt: u64, out: &mut Vec<u8>) {
        varint((u64::from(no) << 3) | wt, out);
    }

    pub fn f_varint(no: u32, v: i64, out: &mut Vec<u8>) {
        key(no, 0, out);
        varint(v as u64, out);
    }

    pub fn f_bytes(no: u32, v: &[u8], out: &mut Vec<u8>) {
        key(no, 2, out);
        varint(v.len() as u64, out);
        out.extend_from_slice(v);
    }

    pub fn f_fixed64(no: u32, v: u64, out: &mut Vec<u8>) {
        key(no, 1, out);
        out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn f_fixed32(no: u32, v: u32, out: &mut Vec<u8>) {
        key(no, 5, out);
        out.extend_from_slice(&v.to_le_bytes());
    }

    #[allow(dead_code)]
    pub fn push(out: &mut Vec<u8>, fields: &[(u32, WireValue)]) {
        for (no, v) in fields {
            match v {
                WireValue::Varint(x) => f_varint(*no, *x, out),
                WireValue::Bytes(b) => f_bytes(*no, b, out),
                WireValue::Fixed64(x) => f_fixed64(*no, *x, out),
                WireValue::Fixed32(x) => f_fixed32(*no, *x, out),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_wire_types() {
        let mut buf = Vec::new();
        encode::f_varint(1, 300, &mut buf);
        encode::f_varint(2, -1, &mut buf);
        encode::f_bytes(3, "hi".as_bytes(), &mut buf);
        encode::f_fixed64(4, 0x0102030405060708, &mut buf);
        encode::f_fixed32(5, 0x0A0B0C0D, &mut buf);
        encode::f_varint(40800, 7, &mut buf);

        let m = Message::decode(&buf);
        assert!(!m.truncated);
        assert_eq!(m.varint(1), Some(300));
        assert_eq!(m.varint(2), Some(-1));
        assert_eq!(m.text(3).as_deref(), Some("hi"));
        assert_eq!(m.get(4), Some(&WireValue::Fixed64(0x0102030405060708)));
        assert_eq!(m.get(5), Some(&WireValue::Fixed32(0x0A0B0C0D)));
        assert_eq!(m.varint(40800), Some(7));
    }

    #[test]
    fn repeated_fields_keep_order() {
        let mut buf = Vec::new();
        encode::f_bytes(40800, b"a", &mut buf);
        encode::f_bytes(40800, b"bb", &mut buf);
        let m = Message::decode(&buf);
        let sizes: Vec<usize> = m.all(40800).filter_map(WireValue::bytes_len).collect();
        assert_eq!(sizes, vec![1, 2]);
    }

    #[test]
    fn truncated_input_keeps_earlier_fields() {
        let mut buf = Vec::new();
        encode::f_varint(45002, 1, &mut buf);
        // length-delimited field claiming more bytes than exist
        // field 2, length-delimited, claiming 64 bytes that are not there
        buf.extend_from_slice(&[0x12, 0x40]);
        let m = Message::decode(&buf);
        assert!(m.truncated);
        assert_eq!(m.varint(45002), Some(1));
    }

    #[test]
    fn empty_and_garbage_do_not_panic() {
        assert!(Message::decode(&[]).is_empty());
        assert!(Message::decode(&[0xff]).truncated);
        // unsupported wire type (group end)
        assert!(Message::decode(&[0x0c]).truncated);
    }

    impl WireValue {
        fn bytes_len(&self) -> Option<usize> {
            match self {
                WireValue::Bytes(b) => Some(b.len()),
                _ => None,
            }
        }
    }
}
