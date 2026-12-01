/* The loader, where the GPU firmware loads kernel= (0x8000). Its stack grows down from 0x8000.
   Everything it owns must end below the app's load region (boot::LOAD_ADDRESS), which the loader
   writes to as memory no Rust object owns. */
__image_origin = 0x8000;
INCLUDE sections.x
ASSERT(__image_end <= 0x200000, "the loader overlaps the app's load region at 0x200000")
