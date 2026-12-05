fn main() {
    println!("cargo:rerun-if-changed=windows.rc");
    println!("cargo:rerun-if-changed=hephaestus.manifest");
    println!("cargo:rerun-if-changed=../../assets/hephaestus.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("windows.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Windows resources could not be embedded");
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("PROFILE").as_deref() == Ok("release")
    {
        for library in ["msvcrt", "vcruntime", "libucrt"] {
            println!("cargo:rustc-link-arg-bin=hephaestus=/NODEFAULTLIB:{library}.lib");
        }
        for library in ["libcmt", "libvcruntime", "ucrt"] {
            println!("cargo:rustc-link-arg-bin=hephaestus=/DEFAULTLIB:{library}.lib");
        }
    }
}
