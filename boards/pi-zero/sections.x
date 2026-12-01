/* Section layout shared by app.x and loader.x, which set the origin first.
   The first byte is _start (src/boot.rs): a branch over the image marker word. */
ENTRY(_start)

SECTIONS
{
    . = __image_origin;
    .text : { KEEP(*(.text.boot)) *(.text .text.*) }
    .rodata : ALIGN(4) { *(.rodata .rodata.*) }
    .data : ALIGN(4) { *(.data .data.*) }
    .bss (NOLOAD) : ALIGN(4)
    {
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    }
    __image_end = .;
    /* panic = "abort": no unwinding tables needed. */
    /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
