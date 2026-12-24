cmake_minimum_required(VERSION 3.22.1)
project(secparaudio C)

# Stream audio through AAudio, which reaches the low-latency (MMAP) output that AudioTrack cannot.
add_library(secparaudio SHARED secpar_audio.c)
# The app supports Android 8.0; calls added in Android 9 are guarded with __builtin_available.
target_compile_definitions(secparaudio PRIVATE __ANDROID_UNAVAILABLE_SYMBOLS_ARE_WEAK__)
target_compile_options(secparaudio PRIVATE -Werror=unguarded-availability)
target_link_libraries(secparaudio aaudio log)

# The error correction's arithmetic on the processor's vector instructions.
add_library(secparfec SHARED secpar_fec.c)
target_compile_options(secparfec PRIVATE -O3)

# The picture transfers of USB webcams, which Android's own USB calls have no way for.
add_library(secparusbcam SHARED secpar_usbcam.c)
