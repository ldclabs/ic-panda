use std::hash::{DefaultHasher, Hasher};

fn main() {
    // This private crate's package version stays fixed across app releases.
    // Revisit skipped rows once when the code reading them changes.
    let mut reader = DefaultHasher::new();
    for path in [
        "src/codec.rs",
        "src/email/cache.rs",
        "src/email/mime.rs",
        "src/email/mod.rs",
        "src/email/operations.rs",
        "src/email/pqmail.rs",
        "../dmsg_protocol/src/email.rs",
        "../dmsg_protocol/src/email/inbound.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
        reader.write(&std::fs::read(path).expect("read email source"));
    }
    println!("cargo:rustc-env=DMSG_EMAIL_READER={:016x}", reader.finish());
}
