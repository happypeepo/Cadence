#!/bin/bash
set -eu
cd "$2"
q=$PWD
if [[ "$1" = linux ]]; then
  os=Linux
  z=$q/tools/lib/python3.12/site-packages/ziglang/zig
  for name in cc c++ ar ranlib; do
    extra=''
    case $name in cc|c++) extra='-target x86_64-linux-gnu.2.28 -mcpu=x86_64_v2';; esac
    printf '#!/bin/bash\nexec "%s" %s %s "$@"\n' "$z" "$name" "$extra" > "$q/z$name"
    chmod +x "$q/z$name"
  done
  cc=$q/zcc; cxx=$q/zc++
  opts="-DCMAKE_AR=$q/zar -DCMAKE_RANLIB=$q/zranlib"
else
  os=Windows
  cc=x86_64-w64-mingw32-gcc
  cxx=x86_64-w64-mingw32-g++
  opts="-DCMAKE_RC_COMPILER=x86_64-w64-mingw32-windres"
fi
cmake -S transcribe -B build-$1 -DCMAKE_BUILD_TYPE=Release -DTRANSCRIBE_BUILD_TESTS=OFF -DTRANSCRIBE_BUILD_EXAMPLES=OFF -DTRANSCRIBE_METAL=OFF -DTRANSCRIBE_INSTALL=ON -DCMAKE_INSTALL_PREFIX=$q/$1 -DTRANSCRIBE_X86_CONSERVATIVE=ON -DCMAKE_SYSTEM_NAME=$os -DCMAKE_SYSTEM_PROCESSOR=x86_64 -DCMAKE_C_COMPILER=$cc -DCMAKE_CXX_COMPILER=$cxx -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY $opts
cmake --build build-$1 --target transcribe -j4
cmake --install build-$1
if [[ $1 = windows ]]; then
  # CMake drops the archive prefix for MinGW. rustc looks for lib*.a.
  (cd windows/lib; for f in ggml*.a; do if [[ ! -e "lib$f" ]]; then ln -s "$f" "lib$f"; fi; done)
fi
