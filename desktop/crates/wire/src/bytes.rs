//! A bounds-checked reader and a small writer. Every decode in this crate goes through
//! [`Reader`], so no index can run past the message.

use crate::Error;

pub(crate) struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Reader { data, at: 0 }
    }

    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(count).ok_or(Error::Truncated)?;
        let chunk = self.data.get(self.at..end).ok_or(Error::Truncated)?;
        self.at = end;
        Ok(chunk)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    pub(crate) fn i16(&mut self) -> Result<i16, Error> {
        Ok(i16::from_be_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// `0` or `1`, as a bool; anything else is out of range.
    pub(crate) fn flag(&mut self, field: &'static str) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Range(field)),
        }
    }

    /// One length byte (1 to `limit`), then that many bytes.
    pub(crate) fn short(&mut self, limit: usize) -> Result<&'a [u8], Error> {
        let size = usize::from(self.u8()?);
        if size == 0 || size > limit {
            return Err(Error::Length);
        }
        self.take(size)
    }

    /// Two length bytes (1 to `limit`), then that many bytes.
    pub(crate) fn long(&mut self, limit: usize) -> Result<&'a [u8], Error> {
        let size = usize::from(self.u16()?);
        if size == 0 || size > limit {
            return Err(Error::Length);
        }
        self.take(size)
    }

    pub(crate) fn end(self) -> Result<(), Error> {
        if self.at == self.data.len() {
            Ok(())
        } else {
            Err(Error::TrailingBytes)
        }
    }
}

/// Appends fields to a message. Encoders check every bound before writing, so what they
/// write always decodes.
pub(crate) struct Writer(pub(crate) Vec<u8>);

impl Writer {
    pub(crate) fn new(kind: u8) -> Self {
        Writer(vec![kind])
    }

    pub(crate) fn u8(mut self, value: u8) -> Self {
        self.0.push(value);
        self
    }

    pub(crate) fn u16(mut self, value: u16) -> Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn i16(mut self, value: i16) -> Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn u32(mut self, value: u32) -> Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn u64(mut self, value: u64) -> Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn flag(self, value: bool) -> Self {
        self.u8(u8::from(value))
    }

    pub(crate) fn bytes(mut self, value: &[u8]) -> Self {
        self.0.extend_from_slice(value);
        self
    }

    /// One length byte, then the bytes. The caller has checked `1 ..= 255`.
    pub(crate) fn short(self, value: &[u8]) -> Self {
        debug_assert!(!value.is_empty() && value.len() <= 255);
        self.u8(value.len() as u8).bytes(value)
    }

    /// Two length bytes, then the bytes. The caller has checked `1 ..= 65535`.
    pub(crate) fn long(self, value: &[u8]) -> Self {
        debug_assert!(!value.is_empty() && value.len() <= usize::from(u16::MAX));
        self.u16(value.len() as u16).bytes(value)
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.0
    }
}

/// Checks a variable field's length before it is encoded.
pub(crate) fn check_len(value: &[u8], limit: usize) -> Result<(), Error> {
    if value.is_empty() || value.len() > limit {
        Err(Error::Length)
    } else {
        Ok(())
    }
}
