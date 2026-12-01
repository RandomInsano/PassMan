//! The `critical-section` implementation: mask IRQ and FIQ on this single core.
//!
//! Nothing enables interrupts yet, but the USB driver's state lives behind `critical_section::Mutex`
//! (`usb-device` requires a `Sync` bus), so this must be correct for when something does.
#![expect(
    unsafe_code,
    reason = "critical-section's Impl trait is unsafe, and masking needs assembly"
)]

use core::arch::asm;

struct MaskInterrupts;

critical_section::set_impl!(MaskInterrupts);

// SAFETY: on a single core, masking IRQ and FIQ means nothing else runs until `release`, and
// `release` restores the previous mask exactly, so nested sections stay masked until the outermost
// one ends.
unsafe impl critical_section::Impl for MaskInterrupts {
    unsafe fn acquire() -> u32 {
        let status: u32;
        // SAFETY: reading CPSR and masking interrupts has no other effect. No `nomem`: the section
        // must also stop the compiler moving memory accesses across it.
        unsafe {
            asm!("mrs {status}, cpsr", "cpsid if", status = out(reg) status, options(nostack))
        };
        status
    }

    unsafe fn release(status: u32) {
        // SAFETY: writes back only the control byte (mode and mask bits) that `acquire` read, in the
        // same mode.
        unsafe { asm!("msr cpsr_c, {status}", status = in(reg) status, options(nostack)) };
    }
}
