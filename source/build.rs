// Puts icon.ico (next to Cargo.toml) into the Windows exe. Without the file the build still works.
fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if windows && std::path::Path::new("icon.ico").exists() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico"); // stored as resource 1
        res.compile().expect("could not embed icon.ico");
    }
}
