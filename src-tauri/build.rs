fn main() {
    // The generated command dispatcher needs about 1 MiB of stack, but Windows
    // reserves only 1 MiB for the main thread, so the first IPC call overflows it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
    tauri_build::build()
}
