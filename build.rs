//! Puts the app icon into the Windows executable, so Explorer, the taskbar and a
//! pinned shortcut show it before (and without) a window being open.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "OwnSSH");
        res.set("FileDescription", "OwnSSH");
        if let Err(e) = res.compile() {
            // A missing resource compiler must not stop the build; the app just has no embedded icon
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
