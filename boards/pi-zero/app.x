/* The app, where the GPU firmware loads kernel= (config.txt): 0x8000. Its stack grows down from
   there. */
__image_origin = 0x8000;
INCLUDE sections.x
