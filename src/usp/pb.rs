//! Minimal bounded protobuf wire codec (no generated code, zero dependencies).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'a> {
    Uint(u64),
    Fixed32(u32),
    Fixed64(u64),
    Bytes(&'a [u8]),
}

impl<'a> Value<'a> {
    pub fn uint(self) -> u64 {
        match self {
            Value::Uint(v) => v,
            Value::Fixed32(v) => u64::from(v),
            Value::Fixed64(v) => v,
            Value::Bytes(_) => 0,
        }
    }

    pub fn bytes(self) -> &'a [u8] {
        match self {
            Value::Bytes(b) => b,
            _ => &[],
        }
    }

    pub fn str(self) -> &'a str {
        std::str::from_utf8(self.bytes()).unwrap_or("")
    }
}

fn read_varint(buf: &mut &[u8]) -> Result<u64, Malformed> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let Some((&b, rest)) = buf.split_first() else {
            return Err(Malformed);
        };
        *buf = rest;
        val |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
    }
    Err(Malformed)
}

/// Decodes all fields in one protobuf message. Rejects deeply nested or malformed wire input.
pub fn fields(mut buf: &[u8]) -> Result<Vec<(u32, Value<'_>)>, Malformed> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        let tag = read_varint(&mut buf)?;
        let num = (tag >> 3) as u32;
        if num == 0 {
            return Err(Malformed);
        }
        let wire = tag & 7;
        let value = match wire {
            0 => Value::Uint(read_varint(&mut buf)?),
            1 => {
                if buf.len() < 8 {
                    return Err(Malformed);
                }
                let (head, tail) = buf.split_at(8);
                buf = tail;
                Value::Fixed64(u64::from_le_bytes(head.try_into().map_err(|_| Malformed)?))
            }
            2 => {
                let len = read_varint(&mut buf)? as usize;
                if len > buf.len() {
                    return Err(Malformed);
                }
                let (head, tail) = buf.split_at(len);
                buf = tail;
                Value::Bytes(head)
            }
            5 => {
                if buf.len() < 4 {
                    return Err(Malformed);
                }
                let (head, tail) = buf.split_at(4);
                buf = tail;
                Value::Fixed32(u32::from_le_bytes(head.try_into().map_err(|_| Malformed)?))
            }
            _ => return Err(Malformed),
        };
        out.push((num, value));
    }
    Ok(out)
}

pub fn get<'a>(fs: &[(u32, Value<'a>)], num: u32) -> Option<Value<'a>> {
    fs.iter().find(|(n, _)| *n == num).map(|(_, v)| *v)
}

pub fn all<'a, 'b>(fs: &'b [(u32, Value<'a>)], num: u32) -> impl Iterator<Item = Value<'a>> + 'b {
    fs.iter().filter(move |(n, _)| *n == num).map(|(_, v)| *v)
}

pub fn map<'a>(fs: &[(u32, Value<'a>)], num: u32) -> Vec<(&'a str, &'a str)> {
    let mut out = Vec::new();
    for entry in all(fs, num) {
        if let Ok(ef) = fields(entry.bytes()) {
            let k = get(&ef, 1).map(Value::str).unwrap_or("");
            let v = get(&ef, 2).map(Value::str).unwrap_or("");
            out.push((k, v));
        }
    }
    out
}

#[derive(Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    fn varint(&mut self, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            self.buf.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn tag(&mut self, num: u32, wire: u8) {
        self.varint((u64::from(num) << 3) | u64::from(wire));
    }

    pub fn uint(&mut self, num: u32, v: u64) -> &mut Self {
        if v != 0 {
            self.tag(num, 0);
            self.varint(v);
        }
        self
    }

    pub fn bool(&mut self, num: u32, v: bool) -> &mut Self {
        if v {
            self.uint(num, 1);
        }
        self
    }

    pub fn fixed32(&mut self, num: u32, v: u32) -> &mut Self {
        if v != 0 {
            self.tag(num, 5);
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
        self
    }

    pub fn bytes(&mut self, num: u32, v: &[u8]) -> &mut Self {
        if !v.is_empty() {
            self.tag(num, 2);
            self.varint(v.len() as u64);
            self.buf.extend_from_slice(v);
        }
        self
    }

    pub fn str(&mut self, num: u32, v: &str) -> &mut Self {
        self.bytes(num, v.as_bytes())
    }

    pub fn str_item(&mut self, num: u32, v: &str) -> &mut Self {
        self.tag(num, 2);
        self.varint(v.len() as u64);
        self.buf.extend_from_slice(v.as_bytes());
        self
    }

    pub fn msg(&mut self, num: u32, build: impl FnOnce(&mut Writer)) -> &mut Self {
        let mut inner = Writer::default();
        build(&mut inner);
        self.tag(num, 2);
        self.varint(inner.buf.len() as u64);
        self.buf.extend_from_slice(&inner.buf);
        self
    }

    pub fn entry(&mut self, num: u32, k: &str, v: &str) -> &mut Self {
        self.msg(num, |w| {
            w.str(1, k).str(2, v);
        })
    }
}
