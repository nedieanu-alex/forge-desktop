fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && let Err(err) = stamp_windows_resource()
    {
        println!("cargo:warning=no Windows version resource: {err}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn stamp_windows_resource() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=../../design/logo/forge.ico");
    println!("cargo:rerun-if-changed=build.rs");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../design/logo/forge.ico")
        .set("ProductName", "Forge")
        .set("FileDescription", "Forge")
        .set("InternalName", "forge")
        .set("OriginalFilename", "forge.exe")
        .set("CompanyName", "nedieanu-alex");
    resource.compile()
}
