//! Global logger that never masks interrupts. A context that starts a frame while another owns the
//! logger has its whole frame dropped and counted.
//!
//! The owner is the IPSR value: 0 in thread mode, otherwise the active exception number. This is
//! only correct when all thread-mode code is one execution context (e.g. a single thread-mode
//! executor plus interrupt executors); thread-mode tasks switched mid-frame by an RTOS would all
//! look like the owner and panic as reentrant.

use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(feature = "bbq")]
use crate::bbq;
#[cfg(feature = "rtt")]
use crate::rtt::handle;
use crate::{flush_frame, frame_write, ENCODER};

#[cfg(not(target_arch = "arm"))]
compile_error!("the `drop-on-contention` feature is only supported on ARM targets");

const NO_OWNER: u32 = u32::MAX;

static OWNER: AtomicU32 = AtomicU32::new(NO_OWNER);
static DROPPED: AtomicU32 = AtomicU32::new(0);

/// Frames dropped because another execution context owned the logger.
pub fn dropped_frames() -> u32 {
    DROPPED.load(Ordering::Relaxed)
}

fn current_context() -> u32 {
    let ipsr: u32;
    // safety: reading IPSR has no side effects.
    unsafe {
        core::arch::asm!(
            "mrs {}, ipsr",
            out(reg) ipsr,
            options(nomem, nostack, preserves_flags)
        );
    }
    ipsr
}

fn is_owner() -> bool {
    OWNER.load(Ordering::Relaxed) == current_context()
}

#[defmt::global_logger]
struct Logger;

unsafe impl defmt::Logger for Logger {
    fn acquire() {
        let context = current_context();
        if OWNER.load(Ordering::Relaxed) == context {
            panic!("defmt logger taken reentrantly")
        }
        if OWNER
            .compare_exchange(NO_OWNER, context, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            // Every later call from this context is a no-op until the owner releases.
            DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }

        #[cfg(feature = "bbq")]
        if bbq::should_bail() {
            match bbq::check_latch(Ordering::Relaxed) {
                Err(bbq::Error::UseBeforeInitLatchingFault) => {
                    unreachable!("defmt_brtt is not initialized.")
                }
                _ => unreachable!("Internal error"),
            }
        }

        // safety: accessing the `static mut` is OK because this context owns the logger.
        unsafe { ENCODER.start_frame(|b| frame_write(b)) }
    }

    unsafe fn flush() {
        if !is_owner() {
            return;
        }
        // safety: accessing the frame buffer is OK because this context owns the logger.
        flush_frame();

        #[cfg(feature = "rtt")]
        // safety: accessing the `&'static _` is OK because this context owns the logger.
        handle().flush();
    }

    unsafe fn release() {
        if !is_owner() {
            return;
        }
        // safety: accessing the `static mut` is OK because this context owns the logger.
        ENCODER.end_frame(|b| frame_write(b));
        // safety: accessing the frame buffer is OK because this context owns the logger.
        flush_frame();

        #[cfg(feature = "bbq")]
        bbq::commit_w_grant();

        OWNER.store(NO_OWNER, Ordering::Release);

        // Wake the defmt consumer's waker
        #[cfg(feature = "async-await")]
        bbq::DefmtConsumer::waker().wake();
    }

    unsafe fn write(bytes: &[u8]) {
        if !is_owner() {
            return;
        }

        #[cfg(all(feature = "bbq", not(feature = "rtt")))]
        // Return early to avoid the encoder having to encode bytes we are going to throw away
        if bbq::check_latch(Ordering::Relaxed).is_err() {
            return;
        }

        // safety: accessing the `static mut` is OK because this context owns the logger.
        ENCODER.write(bytes, |b| frame_write(b));
    }
}
