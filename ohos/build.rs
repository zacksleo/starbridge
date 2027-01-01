fn main() {
    let ndk = std::env::var("OHOS_NDK_HOME").expect("set OHOS_NDK_HOME to the native SDK");
    println!("cargo:rustc-link-search=native={ndk}/sysroot/usr/lib/aarch64-linux-ohos");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rustc-link-search=native=hap/entry/libs/arm64-v8a");
    println!("cargo:rerun-if-changed=hap/entry/libs/arm64-v8a/libsbnet.so");
    tauri_build::build()
}
