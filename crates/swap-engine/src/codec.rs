// SPDX-License-Identifier: BSD-3-Clause
//! The one way in which this crate writes values as bytes, for messages and for the journal. Numbers are big-endian.
//! Reading is strict: nothing may be missing, and nothing may be left over.

/// The bytes are not what they should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BadBytes;

#[derive(Default)]
pub(crate) struct Writer(Vec<u8>);

impl Writer {
    pub(crate) fn bytes(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(bytes);
        self
    }

    pub(crate) fn u8(self, n: u8) -> Self {
        self.bytes(&[n])
    }

    pub(crate) fn u32(self, n: u32) -> Self {
        self.bytes(&n.to_be_bytes())
    }

    pub(crate) fn u64(self, n: u64) -> Self {
        self.bytes(&n.to_be_bytes())
    }

    pub(crate) fn u128(self, n: u128) -> Self {
        self.bytes(&n.to_be_bytes())
    }

    /// Bytes of any number, with the number in front.
    pub(crate) fn long(self, bytes: &[u8]) -> Self {
        self.u64(bytes.len() as u64).bytes(bytes)
    }

    pub(crate) fn end(self) -> Vec<u8> {
        self.0
    }
}

pub(crate) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub(crate) fn bytes<const N: usize>(&mut self) -> Result<[u8; N], BadBytes> {
        let (bytes, rest) = self.0.split_first_chunk().ok_or(BadBytes)?;
        self.0 = rest;
        Ok(*bytes)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, BadBytes> {
        self.bytes().map(u8::from_be_bytes)
    }

    pub(crate) fn u32(&mut self) -> Result<u32, BadBytes> {
        self.bytes().map(u32::from_be_bytes)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, BadBytes> {
        self.bytes().map(u64::from_be_bytes)
    }

    pub(crate) fn u128(&mut self) -> Result<u128, BadBytes> {
        self.bytes().map(u128::from_be_bytes)
    }

    pub(crate) fn long(&mut self) -> Result<&'a [u8], BadBytes> {
        let count = usize::try_from(self.u64()?).map_err(|_| BadBytes)?;
        let (bytes, rest) = self.0.split_at_checked(count).ok_or(BadBytes)?;
        self.0 = rest;
        Ok(bytes)
    }

    /// Letters, digits and signs of ASCII, without spaces. Addresses and proofs of Ombre contain nothing else.
    pub(crate) fn text(&mut self) -> Result<String, BadBytes> {
        let bytes = self.long()?;
        if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_graphic) {
            return Err(BadBytes);
        }
        Ok(bytes.iter().copied().map(char::from).collect())
    }

    /// Everything must have been read.
    pub(crate) fn end(self) -> Result<(), BadBytes> {
        if self.0.is_empty() { Ok(()) } else { Err(BadBytes) }
    }
}
