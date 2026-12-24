default:
    @just --list

preview:
    cargo run --release -- --preview

live:
    cargo run --release -- --live

kindle-build:
    CC_armv7_unknown_linux_musleabihf=arm-linux-musleabihf-gcc CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER=arm-linux-musleabihf-gcc RUSTC="$(rustup which --toolchain stable rustc)" rustup run stable cargo build --release --target armv7-unknown-linux-musleabihf

kindle4-build:
    CC_armv7_unknown_linux_musleabi=arm-linux-musleabihf-gcc CFLAGS_armv7_unknown_linux_musleabi="-mfloat-abi=soft" CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABI_LINKER=arm-linux-musleabihf-gcc RUSTFLAGS="-C link-arg=-mfloat-abi=soft" RUSTC="$(rustup which --toolchain stable rustc)" rustup run stable cargo build --release --target armv7-unknown-linux-musleabi
