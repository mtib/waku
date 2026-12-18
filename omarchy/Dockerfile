FROM rust:1-bookworm
RUN dpkg --add-architecture arm64 && apt-get update && apt-get install -y --no-install-recommends \
  pkg-config cmake clang git crossbuild-essential-arm64 \
  libxkbcommon-dev:arm64 libxkbcommon-x11-dev:arm64 libfontconfig1-dev:arm64 libfreetype-dev:arm64 \
  libwayland-dev:arm64 libx11-dev:arm64 libx11-xcb-dev:arm64 libxcb1-dev:arm64 libxi-dev:arm64 libxtst-dev:arm64 \
  && rustup target add aarch64-unknown-linux-gnu
ENV PKG_CONFIG_ALLOW_CROSS=1 \
  PKG_CONFIG_LIBDIR_aarch64_unknown_linux_gnu=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
  CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
  BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_gnu="--target=aarch64-linux-gnu -I/usr/include/aarch64-linux-gnu" \
  CARGO_TERM_PROGRESS_WHEN=never
