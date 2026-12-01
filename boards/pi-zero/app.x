/* The app, at the address the loader jumps to (boot::LOAD_ADDRESS) and the GPU firmware loads
   app.img to (initramfs in config.txt). Its stack still grows down from 0x8000. */
__image_origin = 0x200000;
INCLUDE sections.x
