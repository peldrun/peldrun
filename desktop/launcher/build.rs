// desktop/launcher/build.rs
// Embeds the application icon and version metadata into the Windows
// executable. Windows Explorer reads the icon from the executable's resource
// section, which is compiled at build time by rc.exe (MSVC) or windres (GNU).
//
// On non-Windows platforms this build script is a no-op.

fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        embed_windows_resources();
    }
}

#[cfg(windows)]
fn embed_windows_resources() {
    let mut res = winresource::WindowsResource::new();
    res.set_icon("icon.ico");
    res.set("ProductName", "PELDRUN");
    res.set("FileDescription", "PELDRUN Desktop Launcher");
    res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
    res.set("FileVersion", env!("CARGO_PKG_VERSION"));
    res.set("CompanyName", "PELDRUN");
    res.set("LegalCopyright", "Copyright (C) PELDRUN");

    if let Err(e) = res.compile() {
        panic!(
            "Failed to compile Windows resources. Ensure the Windows SDK \
             (rc.exe) is available or the MinGW toolchain is installed for \
             GNU builds. Underlying error: {}",
            e
        );
    }
}
