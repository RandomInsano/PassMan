//! The first instructions after the GPU firmware hands over.
//!
//! The image starts with a branch over one marker word, so an update ([`crate::firmware_update`])
//! can tell an app image from anything else before saving it.
#![expect(
    unsafe_code,
    reason = "the entry point must be assembly: there is no stack yet"
)]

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
