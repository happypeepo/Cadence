#!/bin/bash
set -eu
q=$(cd "$1" && pwd)
cp tools/gguf-q3/link-linux "$q/link-linux"
chmod +x "$q/link-linux"
export CARGO_TARGET_DIR=$q/rust TRANSCRIBE_DIR=$q/linux CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=$q/link-linux
cargo build --locked --release -p cadence-gguf --target x86_64-unknown-linux-gnu -j4
export CARGO_TARGET_DIR=$q/rust TRANSCRIBE_DIR=$q/windows CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C link-arg=$(x86_64-w64-mingw32-g++ -print-file-name=libstdc++.a) -C link-arg=$(x86_64-w64-mingw32-gcc -print-file-name=libwinpthread.a) -C link-arg=-Wl,--start-group,-lgcc,-lgcc_eh,-lmingwex,-lmsvcrt,-lkernel32,-ladvapi32,--end-group"
cargo build --locked --release -p cadence-gguf --target x86_64-pc-windows-gnu -j4
x86_64-w64-mingw32-objdump -p $q/rust/x86_64-pc-windows-gnu/release/cadence-gguf-host.exe |grep 'DLL Name'
