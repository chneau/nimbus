FROM rust:1.100-bookworm

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential ca-certificates git pkg-config nasm cmake clang libclang-dev \
      mingw-w64 zip \
    && rm -rf /var/lib/apt/lists/*

RUN rustup target add x86_64-pc-windows-gnu

ENV CARGO_TARGET_DIR=/build/target \
    CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc \
    CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++ \
    AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    CMAKE_C_COMPILER=x86_64-w64-mingw32-gcc \
    CMAKE_CXX_COMPILER=x86_64-w64-mingw32-g++

WORKDIR /src
CMD ["bash", "packaging/windows/cross-build.sh"]
