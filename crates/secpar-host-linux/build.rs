fn main() {
    println!("cargo:rerun-if-changed=native/va");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        cc::Build::new().cpp(true).std("c++17").include("native/va/include").warnings(false).flag_if_supported("-Wall").file("native/va/bridge.cpp").compile("secpar_va");
        println!("cargo:rustc-link-lib=dl");
    }
}
