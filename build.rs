// Builds the small C++ wrapper over AMD ADLX (native/adlx_shim.cpp).
fn main() {
    println!("cargo:rerun-if-changed=native/adlx_shim.cpp");
    println!("cargo:rerun-if-changed=native/adlx_settings.h");
    cc::Build::new()
        .cpp(true)
        .file("native/adlx_shim.cpp")
        .include("third_party/adlx/Include")
        .flag_if_supported("/std:c++17")
        .flag_if_supported("/EHsc")
        .define("UNICODE", None)
        .define("NOMINMAX", None)
        .warnings(false)
        .compile("adlx_shim");
}
