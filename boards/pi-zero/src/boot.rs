//! The first instructions after the GPU firmware (or the loader) hands over, and the hand-over from
//! the loader to the app.
//!
//! Every image starts with a branch over one marker word, so the loader can tell an app image from
//! whatever else is in memory at the load address. The [`LoadRegion`] is RAM that belongs to no Rust
//! object while the loader runs: `loader.x` keeps the loader's whole image, `.bss` and stack below
//! it, and the GPU firmware puts the app from the SD card there (`initramfs` in config.txt).
#![expect(
    unsafe_code,
    reason = "the entry point must be assembly (there is no stack yet), and the loader writes and \
              jumps into RAM no Rust object owns"
)]

use core::ptr;

/// The marker word at offset 4 of every image ("PMAP" in memory order).
pub const IMAGE_MARKER: u32 = u32::from_le_bytes(*b"PMAP");

core::arch::global_asm!(
    r#"
.section .text.boot, "ax"
.global _start
_start:
    b 3f
    .word {marker}
3:
    // SCTLR: allow unaligned accesses (U, bit 22; the target already compiles with strict
    // alignment, this is for safety), clear alignment faults (A, bit 1), and turn on the
    // instruction cache (I, bit 12) and branch prediction (Z, bit 11).
    mrc p15, 0, r0, c1, c0, 0
    orr r0, r0, #(1 << 22)
    orr r0, r0, #(1 << 12)
    orr r0, r0, #(1 << 11)
    bic r0, r0, #(1 << 1)
    mcr p15, 0, r0, c1, c0, 0

    // The hard-float ABI uses VFP registers: give cp10 and cp11 full access, then enable the VFP.
    mrc p15, 0, r0, c1, c0, 2
    orr r0, r0, #(0xF << 20)
    mcr p15, 0, r0, c1, c0, 2
    mov r0, #0
    mcr p15, 0, r0, c7, c5, 4
    mov r0, #0x40000000
    vmsr fpexc, r0

    ldr sp, =0x8000

    // Zero .bss before any Rust code can read a static.
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
1:  cmp r0, r1
    strlo r2, [r0], #4
    blo 1b

    bl boot_main
2:  wfe
    b 2b
"#,
    marker = const IMAGE_MARKER,
);

/// Where the loader puts the app, and the app's link address (`app.x`).
pub const LOAD_ADDRESS: usize = 0x20_0000;
/// The largest app the loader accepts: 4 MiB, ending at 0x60_0000, far below the GPU's memory.
pub const LOAD_LIMIT_BYTES: u32 = 0x40_0000;

/// The app's RAM while the loader runs. Only the loader may create one, once.
#[derive(Debug)]
pub struct LoadRegion {
    _private: (),
}

/// A write would end past [`LOAD_LIMIT_BYTES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRegion;

impl LoadRegion {
    /// Claims the region.
    ///
    /// # Safety
    /// Call at most once, in the loader, which `loader.x` links entirely below [`LOAD_ADDRESS`].
    /// Calling it in the app would hand out the app's own memory.
    pub unsafe fn claim() -> Self {
        Self { _private: () }
    }

    /// Copies `bytes` to `offset` from the start of the region.
    ///
    /// # Errors
    /// [`OutOfRegion`] if they would end past [`LOAD_LIMIT_BYTES`]; nothing is written then.
    pub fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), OutOfRegion> {
        let end = u64::from(offset).saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if end > u64::from(LOAD_LIMIT_BYTES) {
            return Err(OutOfRegion);
        }
        let start = LOAD_ADDRESS.saturating_add(usize::try_from(offset).map_err(|_| OutOfRegion)?);
        for (address, &byte) in (start..).zip(bytes) {
            // SAFETY: `address` is inside the region (checked above), which no Rust object owns
            // while the loader runs (`claim`'s contract). Volatile, so the stores aren't dropped as
            // dead before the jump.
            unsafe { ptr::write_volatile(ptr::with_exposed_provenance_mut::<u8>(address), byte) }
        }
        Ok(())
    }

    /// Copies `bytes.len()` bytes from `offset` in the region into `bytes`.
    ///
    /// # Errors
    /// [`OutOfRegion`] if they would end past [`LOAD_LIMIT_BYTES`]; `bytes` is untouched then.
    pub fn read(&self, offset: u32, bytes: &mut [u8]) -> Result<(), OutOfRegion> {
        let end = u64::from(offset).saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if end > u64::from(LOAD_LIMIT_BYTES) {
            return Err(OutOfRegion);
        }
        let start = LOAD_ADDRESS.saturating_add(usize::try_from(offset).map_err(|_| OutOfRegion)?);
        for (address, byte) in (start..).zip(bytes) {
            // SAFETY: `address` is inside the region (checked above), which no Rust object owns
            // while the loader runs (`claim`'s contract).
            *byte = unsafe { ptr::read_volatile(ptr::with_exposed_provenance::<u8>(address)) };
        }
        Ok(())
    }

    /// Whether the region starts with an app image: the marker word at offset 4.
    pub fn holds_app(&self) -> bool {
        let address = LOAD_ADDRESS.saturating_add(4);
        // SAFETY: an aligned word inside the region, which no Rust object owns.
        let word = unsafe { ptr::read_volatile(ptr::with_exposed_provenance::<u32>(address)) };
        word == IMAGE_MARKER
    }

    /// Jumps to the image in the region. The caller has checked [`Self::holds_app`] and quietened
    /// the hardware it used (USB disconnected); the app sets everything up again from scratch.
    pub fn start_app(self) -> ! {
        // SAFETY: invalidates the instruction cache and branch predictor so no stale loader
        // instructions run from the region, then branches to the app's `_start`, which needs no
        // state from the loader (it sets its own stack and `.bss`). Interrupts are off.
        unsafe {
            core::arch::asm!(
                "mcr p15, 0, r1, c7, c5, 0",
                "mcr p15, 0, r1, c7, c5, 6",
                "mcr p15, 0, r1, c7, c10, 4",
                "mcr p15, 0, r1, c7, c5, 4",
                "bx r0",
                in("r0") LOAD_ADDRESS,
                in("r1") 0_u32,
                options(noreturn),
            )
        }
    }
}
