fn main() {
    // Windows GNU defaults to a 1 MiB main thread stack, which overflows on deep shell recursion
    // (~250 frames) before the shell's function-nesting limit can report a clean error.
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "windows" && env == "gnu" {
        println!("cargo:rustc-link-arg=-Wl,--stack,8388608");
    } else if os == "windows" && env == "msvc" {
        println!("cargo:rustc-link-arg=/STACK:8388608");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
