//! Fixed-layout writing and reading for record bodies. Big-endian, like the protocol.

use crate::PipeError;

pub(crate) struct Out(pub(crate) Vec<u8>);

impl Out {
    pub(crate) fn new() -> Out {
        Out(Vec::new())
    }

    pub(crate) fn u8(mut self, v: u8) -> Out {
        self.0.push(v);
        self
    }

    pub(crate) fn u16(mut self, v: u16) -> Out {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub(crate) fn u32(mut self, v: u32) -> Out {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub(crate) fn u64(mut self, v: u64) -> Out {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub(crate) fn bytes(mut self, v: &[u8]) -> Out {
        self.0.extend_from_slice(v);
        self
    }

    /// A `u32` length, then the value in a zero-padded slot of `slot` bytes.
    pub(crate) fn slot(self, v: &[u8], slot: usize) -> Out {
        debug_assert!(v.len() <= slot);
        let mut out = self.u32(v.len() as u32).bytes(v);
        out.0.resize(out.0.len() + slot - v.len(), 0);
        out
    }

    /// A `u16` length, then the value.
    pub(crate) fn text(self, v: &str) -> Out {
        self.u16(v.len() as u16).bytes(v.as_bytes())
    }
}

pub(crate) struct In<'a> {
    rest: &'a [u8],
}

impl<'a> In<'a> {
    pub(crate) fn new(body: &'a [u8]) -> In<'a> {
        In { rest: body }
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], PipeError> {
        if self.rest.len() < n {
            return Err(PipeError::Size);
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], PipeError> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, PipeError> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, PipeError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, PipeError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, PipeError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// A slot written by [`Out::slot`]: the length must be 1 to `slot`, and every byte
    /// past it zero.
    pub(crate) fn slot(&mut self, slot: usize, field: &'static str) -> Result<&'a [u8], PipeError> {
        let len = self.u32()? as usize;
        let all = self.take(slot)?;
        if len == 0 || len > slot {
            return Err(PipeError::Range(field));
        }
        if all[len..].iter().any(|b| *b != 0) {
            return Err(PipeError::Padding);
        }
        Ok(&all[..len])
    }

    /// A `u16` length and UTF-8 text of at most `max` bytes.
    pub(crate) fn text(&mut self, max: usize, field: &'static str) -> Result<String, PipeError> {
        let len = self.u16()? as usize;
        if len > max {
            return Err(PipeError::Range(field));
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| PipeError::Range(field))
    }

    pub(crate) fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.rest)
    }

    pub(crate) fn end(&self) -> Result<(), PipeError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(PipeError::Size)
        }
    }
}
