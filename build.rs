//! Puts the icon and the settings Windows reads at startup into the program.

fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico");
        resource.set_manifest_file("assets/app.manifest");
        resource.set("ProductName", "BetterClipboard");
        resource.set("FileDescription", "BetterClipboard");
        resource.compile().expect("the icon and manifest could not be added");
        // Load these only when a window opens. Waiting in the background needs none of them.
        for library in ["d2d1", "dwrite", "windowscodecs", "oleacc", "rstrtmgr"] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
    println!("cargo:rerun-if-changed=assets");
}
