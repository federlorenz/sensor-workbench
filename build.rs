//! On Windows, put the app's icon and name into the executable, for
//! Explorer, the Start menu and the taskbar.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/icon/icon.ico")
            .set("FileDescription", "Sensor Workbench")
            .set("ProductName", "Sensor Workbench");
        resource.compile().expect("Embed the Windows icon");
    }
}
