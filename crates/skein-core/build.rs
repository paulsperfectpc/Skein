fn main() {
    // Vendored OpenSSL + SQLCipher on Windows links against Windows CNG (BCryptGenRandom).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-lib=bcrypt");
    }
}
