//! Collects encoded bytes so the sinks run once per chunk instead of once per byte; the encoder
//! emits its output a byte at a time.

use core::cell::UnsafeCell;

/// Encoded bytes collected before they are handed to the sinks.
const CHUNK_LEN: usize = 64;

pub(crate) struct Batch {
    buf: [u8; CHUNK_LEN],
    len: usize,
}

impl Batch {
    const fn new() -> Self {
        Self {
            buf: [0; CHUNK_LEN],
            len: 0,
        }
    }

    /// Appends `bytes`, handing a full chunk to `sink` whenever the buffer fills.
    #[inline(always)]
    pub(crate) fn push(&mut self, bytes: &[u8], mut sink: impl FnMut(&[u8])) {
        for &byte in bytes {
            if self.len == CHUNK_LEN {
                sink(&self.buf);
                self.len = 0;
            }
            self.buf[self.len] = byte;
            self.len += 1;
        }
    }

    /// Hands any collected bytes to `sink`.
    pub(crate) fn flush(&mut self, mut sink: impl FnMut(&[u8])) {
        if self.len > 0 {
            sink(&self.buf[..self.len]);
            self.len = 0;
        }
    }
}

/// A [`Batch`] shared by every frame; only touched while holding the logger's critical section.
pub(crate) struct BatchCell(UnsafeCell<Batch>);

unsafe impl Sync for BatchCell {}

impl BatchCell {
    pub(crate) const fn new() -> Self {
        Self(UnsafeCell::new(Batch::new()))
    }

    /// # Safety
    /// Only call while holding the logger's critical section.
    #[allow(clippy::mut_from_ref)]
    pub(crate) unsafe fn get(&self) -> &mut Batch {
        &mut *self.0.get()
    }
}
