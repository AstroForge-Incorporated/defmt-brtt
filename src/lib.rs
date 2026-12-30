#![no_std]

mod consts;

#[cfg(feature = "bbq")]
mod bbq;
#[cfg(feature = "bbq")]
#[allow(deprecated)]
pub use bbq::internal_initialize;
#[cfg(feature = "bbq")]
pub use bbq::{DefmtConsumer, Error as BBQError, GrantR, SplitGrantR};

#[cfg(feature = "rtt")]
mod rtt;
#[cfg(all(feature = "rtt", not(feature = "drop-on-contention")))]
use rtt::handle;

#[cfg(feature = "async-await")]
mod csec_waker;

#[cfg(feature = "drop-on-contention")]
mod drop_on_contention;
#[cfg(feature = "drop-on-contention")]
pub use drop_on_contention::dropped_frames;

use core::cell::UnsafeCell;
#[cfg(not(feature = "drop-on-contention"))]
use core::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(any(feature = "rtt", feature = "bbq")))]
compile_error!("You must select at least one of the `rtt` or `bbq` features (or both).");

#[cfg(not(feature = "bbq"))]
#[macro_export]
macro_rules! init {
    ($path:path) => {
        Result::<(), ()>::Ok(())
    };
    () => {
        Result::<(), ()>::Ok(())
    };
}

#[cfg(not(feature = "drop-on-contention"))]
#[defmt::global_logger]
struct Logger;

/// Global logger lock.
#[cfg(not(feature = "drop-on-contention"))]
static TAKEN: AtomicBool = AtomicBool::new(false);
#[cfg(not(feature = "drop-on-contention"))]
static mut CS_RESTORE: critical_section::RestoreState = critical_section::RestoreState::invalid();
static mut ENCODER: defmt::Encoder = defmt::Encoder::new();
/// Encoded bytes collected before they are handed to `combined_write`.
const FRAME_BUFFER_LEN: usize = 64;

/// Collects encoded bytes so the sinks run once per chunk; the encoder emits its output a byte at
/// a time.
static FRAME_BUFFER: FrameBuffer = FrameBuffer(UnsafeCell::new(heapless::Vec::new()));

struct FrameBuffer(UnsafeCell<heapless::Vec<u8, FRAME_BUFFER_LEN>>);

// safety: only accessed by the context that owns the logger.
unsafe impl Sync for FrameBuffer {}

fn combined_write(_data: &[u8]) {
    #[cfg(feature = "rtt")]
    rtt::do_write(_data);
    #[cfg(feature = "bbq")]
    bbq::do_write(_data);
}

/// Encoder output sink.
///
/// # Safety
/// Only call from the context that owns the logger.
unsafe fn frame_write(data: &[u8]) {
    let buffer = &mut *FRAME_BUFFER.0.get();
    for &byte in data {
        if buffer.is_full() {
            combined_write(buffer);
            buffer.clear();
        }
        // Cannot fail: the buffer was emptied above if it was full.
        let _ = buffer.push(byte);
    }
}

/// Hands any buffered bytes to `combined_write`.
///
/// # Safety
/// Only call from the context that owns the logger.
unsafe fn flush_frame() {
    let buffer = &mut *FRAME_BUFFER.0.get();
    if !buffer.is_empty() {
        combined_write(buffer);
        buffer.clear();
    }
}

#[cfg(not(feature = "drop-on-contention"))]
unsafe impl defmt::Logger for Logger {
    fn acquire() {
        // safety: Must be paired with corresponding call to release(), see below
        let restore = unsafe { critical_section::acquire() };

        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        if TAKEN.load(Ordering::Relaxed) {
            panic!("defmt logger taken reentrantly")
        }

        #[cfg(feature = "bbq")]
        if bbq::should_bail() {
            match bbq::check_latch(Ordering::Relaxed) {
                Err(bbq::Error::UseBeforeInitLatchingFault) => {
                    // NOTE(unreachable): this should be protected by
                    // the `init` macro creating the BRTT_INITIALIZED
                    // symbole.
                    unreachable!("defmt_brtt is not initialized.")
                }
                Err(_) => {
                    // NOTE(unreachable): this should simply never happen.
                    // If it does, our reentrancy protection is broken.
                    unreachable!("Internal error")
                }
                Ok(_) => {
                    // NOTE(unreachable): should_bail always sets the latch.
                    unreachable!()
                }
            }
        }

        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        TAKEN.store(true, Ordering::Relaxed);

        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        unsafe { CS_RESTORE = restore };

        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        unsafe { ENCODER.start_frame(|b| frame_write(b)) }
    }

    unsafe fn flush() {
        // safety: accessing the frame buffer is OK because we have acquired a critical section.
        flush_frame();

        #[cfg(feature = "rtt")]
        // safety: accessing the `&'static _` is OK because we have acquired a critical section.
        handle().flush();
    }

    unsafe fn release() {
        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        ENCODER.end_frame(|b| frame_write(b));
        // safety: accessing the frame buffer is OK because we have acquired a critical section.
        flush_frame();

        #[cfg(feature = "bbq")]
        bbq::commit_w_grant();

        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        TAKEN.store(false, Ordering::Relaxed);

        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        let restore = CS_RESTORE;

        // safety: Must be paired with corresponding call to acquire(), see above
        critical_section::release(restore);

        // Wake the defmt consumer's waker
        #[cfg(feature = "async-await")]
        bbq::DefmtConsumer::waker().wake();
    }

    unsafe fn write(bytes: &[u8]) {
        #[cfg(all(feature = "bbq", not(feature = "rtt")))]
        // Return early to avoid the encoder having to encode bytes we are going to throw away
        if bbq::check_latch(Ordering::Relaxed).is_err() {
            return;
        }

        // safety: accessing the `static mut` is OK because we have acquired a critical section.
        ENCODER.write(bytes, |b| frame_write(b));
    }
}
