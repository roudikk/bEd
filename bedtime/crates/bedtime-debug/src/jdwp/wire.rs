//! JDWP's wire format: packets (a command, or a reply to one), and the
//! values in them, big-endian. Object, class, method, field and frame ids
//! are as wide as the VM says (`IdSizes`); HotSpot's are all 8 bytes.
//!
//! A packet is its length (header included), an id, flags (0x80 for a
//! reply), then a command's set and number, or a reply's error code, then
//! its data.
use std::io::{Read, Write};

/// The handshake both sides send first.
pub const HANDSHAKE: &[u8] = b"JDWP-Handshake";

/// How wide the VM's ids are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdSizes {
    pub field: usize,
    pub method: usize,
    pub object: usize,
    pub reference_type: usize,
    pub frame: usize,
}

impl Default for IdSizes {
    fn default() -> Self {
        Self {
            field: 8,
            method: 8,
            object: 8,
            reference_type: 8,
            frame: 8,
        }
    }
}

/// A packet as it comes off the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    Command {
        id: u32,
        set: u8,
        command: u8,
        data: Vec<u8>,
    },
    Reply {
        id: u32,
        error: u16,
        data: Vec<u8>,
    },
}

/// A command packet's bytes.
pub fn command(id: u32, set: u8, command: u8, data: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(11 + data.len());
    bytes.extend_from_slice(&((11 + data.len()) as u32).to_be_bytes());
    bytes.extend_from_slice(&id.to_be_bytes());
    bytes.push(0);
    bytes.push(set);
    bytes.push(command);
    bytes.extend_from_slice(data);
    bytes
}

/// Read one packet.
pub fn read_packet(reader: &mut impl Read) -> std::io::Result<Packet> {
    let mut header = [0u8; 11];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header[0..4].try_into().unwrap()) as usize;
    if length < 11 {
        return Err(std::io::Error::other("a JDWP packet shorter than its header"));
    }
    let id = u32::from_be_bytes(header[4..8].try_into().unwrap());
    let mut data = vec![0u8; length - 11];
    reader.read_exact(&mut data)?;
    Ok(if header[8] & 0x80 != 0 {
        Packet::Reply {
            id,
            error: u16::from_be_bytes([header[9], header[10]]),
            data,
        }
    } else {
        Packet::Command {
            id,
            set: header[9],
            command: header[10],
            data,
        }
    })
}

/// Send the handshake and check the VM's.
pub fn handshake(stream: &mut (impl Read + Write)) -> std::io::Result<()> {
    stream.write_all(HANDSHAKE)?;
    let mut answer = [0u8; 14];
    stream.read_exact(&mut answer)?;
    if answer != HANDSHAKE {
        return Err(std::io::Error::other("not a JDWP handshake"));
    }
    Ok(())
}

/// A JDWP location: in a class (its type tag and id), a method, and a code
/// index there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub tag: u8,
    pub class: u64,
    pub method: u64,
    pub index: u64,
}

/// A value with its tag (`I` an int, `L` an object, `s` a string...).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Void,
    Boolean(bool),
    Byte(i8),
    Char(u16),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    /// An object of some kind (its tag: `L`, `s`, `[`, `t`, `g`, `l`, `c`)
    /// and id; 0 is null.
    Object(u8, u64),
}

impl Value {
    pub fn object(&self) -> Option<u64> {
        match self {
            Value::Object(_, id) if *id != 0 => Some(*id),
            _ => None,
        }
    }

    /// The tag a value of a field or variable of this signature has.
    pub fn tag_of(signature: &str) -> u8 {
        signature.as_bytes().first().copied().unwrap_or(b'L')
    }
}

/// Writes a command's data.
#[derive(Default)]
pub struct Writer {
    pub bytes: Vec<u8>,
    sizes: IdSizes,
}

impl Writer {
    pub fn new(sizes: IdSizes) -> Self {
        Self {
            bytes: Vec::new(),
            sizes,
        }
    }

    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.bytes.push(value);
        self
    }

    pub fn i32(&mut self, value: i32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    fn id(&mut self, value: u64, size: usize) -> &mut Self {
        let bytes = value.to_be_bytes();
        self.bytes.extend_from_slice(&bytes[8 - size.min(8)..]);
        self
    }

    pub fn object(&mut self, value: u64) -> &mut Self {
        self.id(value, self.sizes.object)
    }

    pub fn reference_type(&mut self, value: u64) -> &mut Self {
        self.id(value, self.sizes.reference_type)
    }

    pub fn method(&mut self, value: u64) -> &mut Self {
        self.id(value, self.sizes.method)
    }

    pub fn field(&mut self, value: u64) -> &mut Self {
        self.id(value, self.sizes.field)
    }

    pub fn frame(&mut self, value: u64) -> &mut Self {
        self.id(value, self.sizes.frame)
    }

    pub fn string(&mut self, value: &str) -> &mut Self {
        self.i32(value.len() as i32);
        self.bytes.extend_from_slice(value.as_bytes());
        self
    }

    pub fn location(&mut self, location: &Location) -> &mut Self {
        self.u8(location.tag)
            .reference_type(location.class)
            .method(location.method)
            .u64(location.index)
    }
}

/// Reads a reply's or an event's data.
pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    sizes: IdSizes,
}

/// The data ended before what was read from it.
#[derive(Debug, PartialEq, Eq)]
pub struct Short;

impl std::fmt::Display for Short {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JDWP packet ended early")
    }
}

impl From<Short> for String {
    fn from(_: Short) -> Self {
        Short.to_string()
    }
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], sizes: IdSizes) -> Self {
        Self { bytes, at: 0, sizes }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Short> {
        let end = self.at.checked_add(count).ok_or(Short)?;
        let bytes = self.bytes.get(self.at..end).ok_or(Short)?;
        self.at = end;
        Ok(bytes)
    }

    pub fn u8(&mut self) -> Result<u8, Short> {
        Ok(self.take(1)?[0])
    }

    pub fn bool(&mut self) -> Result<bool, Short> {
        Ok(self.u8()? != 0)
    }

    pub fn u16(&mut self) -> Result<u16, Short> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn i32(&mut self) -> Result<i32, Short> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn u64(&mut self) -> Result<u64, Short> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    /// A count, never below 0.
    pub fn count(&mut self) -> Result<usize, Short> {
        Ok(self.i32()?.max(0) as usize)
    }

    fn id(&mut self, size: usize) -> Result<u64, Short> {
        let bytes = self.take(size)?;
        Ok(bytes.iter().fold(0u64, |value, byte| value << 8 | *byte as u64))
    }

    pub fn object(&mut self) -> Result<u64, Short> {
        self.id(self.sizes.object)
    }

    pub fn reference_type(&mut self) -> Result<u64, Short> {
        self.id(self.sizes.reference_type)
    }

    pub fn method(&mut self) -> Result<u64, Short> {
        self.id(self.sizes.method)
    }

    pub fn field(&mut self) -> Result<u64, Short> {
        self.id(self.sizes.field)
    }

    pub fn frame(&mut self) -> Result<u64, Short> {
        self.id(self.sizes.frame)
    }

    pub fn string(&mut self) -> Result<String, Short> {
        let length = self.count()?;
        Ok(String::from_utf8_lossy(self.take(length)?).into_owned())
    }

    pub fn location(&mut self) -> Result<Location, Short> {
        Ok(Location {
            tag: self.u8()?,
            class: self.reference_type()?,
            method: self.method()?,
            index: self.u64()?,
        })
    }

    /// A value with its tag first.
    pub fn value(&mut self) -> Result<Value, Short> {
        let tag = self.u8()?;
        self.untagged(tag)
    }

    /// A value of a type known from `tag`.
    pub fn untagged(&mut self, tag: u8) -> Result<Value, Short> {
        Ok(match tag {
            b'V' => Value::Void,
            b'Z' => Value::Boolean(self.bool()?),
            b'B' => Value::Byte(self.u8()? as i8),
            b'C' => Value::Char(self.u16()?),
            b'S' => Value::Short(self.u16()? as i16),
            b'I' => Value::Int(self.i32()?),
            b'J' => Value::Long(self.u64()? as i64),
            b'F' => Value::Float(f32::from_bits(self.i32()? as u32)),
            b'D' => Value::Double(f64::from_bits(self.u64()?)),
            tag => Value::Object(tag, self.object()?),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.at >= self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_framed_with_its_length_id_and_set() {
        let bytes = command(7, 1, 7, &[]);
        assert_eq!(bytes, [0, 0, 0, 11, 0, 0, 0, 7, 0, 1, 7]);
        let bytes = command(1, 15, 1, &[2, 2]);
        assert_eq!(&bytes[..4], &[0, 0, 0, 13]);
        assert_eq!(&bytes[11..], &[2, 2]);
    }

    #[test]
    fn replies_and_commands_are_told_apart() {
        let mut reply = vec![0, 0, 0, 13, 0, 0, 0, 9, 0x80, 0, 20, 1, 2];
        let packet = read_packet(&mut reply.as_slice()).unwrap();
        assert_eq!(
            packet,
            Packet::Reply {
                id: 9,
                error: 20,
                data: vec![1, 2]
            }
        );
        // An event: set 64, command 100.
        reply = command(3, 64, 100, &[1]);
        assert_eq!(
            read_packet(&mut reply.as_slice()).unwrap(),
            Packet::Command {
                id: 3,
                set: 64,
                command: 100,
                data: vec![1]
            }
        );
    }

    #[test]
    fn ids_values_and_locations_read_back_as_written() {
        let sizes = IdSizes {
            object: 4,
            ..IdSizes::default()
        };
        let location = Location {
            tag: 1,
            class: 0x1122,
            method: 0x3344,
            index: 17,
        };
        let mut writer = Writer::new(sizes);
        writer.object(0xdead).string("héllo").location(&location).i32(-3);
        // A 4-byte object id.
        assert_eq!(&writer.bytes[..4], &[0, 0, 0xde, 0xad]);
        let mut reader = Reader::new(&writer.bytes, sizes);
        assert_eq!(reader.object().unwrap(), 0xdead);
        assert_eq!(reader.string().unwrap(), "héllo");
        assert_eq!(reader.location().unwrap(), location);
        assert_eq!(reader.i32().unwrap(), -3);
        assert!(reader.is_empty());
        assert_eq!(reader.u8(), Err(Short));
    }

    #[test]
    fn tagged_values_are_read_by_their_tag() {
        let mut bytes = vec![b'I', 0, 0, 0, 42, b'Z', 1, b's'];
        bytes.extend_from_slice(&5u64.to_be_bytes());
        bytes.push(b'D');
        bytes.extend_from_slice(&1.5f64.to_bits().to_be_bytes());
        let mut reader = Reader::new(&bytes, IdSizes::default());
        assert_eq!(reader.value().unwrap(), Value::Int(42));
        assert_eq!(reader.value().unwrap(), Value::Boolean(true));
        assert_eq!(reader.value().unwrap(), Value::Object(b's', 5));
        assert_eq!(reader.value().unwrap(), Value::Double(1.5));
    }
}
