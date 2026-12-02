//! Windows: embed the app icon and version info in bc-agents.exe.
fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../../app/src-tauri/icons/icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../app/src-tauri/icons/icon.ico")
            .set("ProductName", "BC Agents")
            .set("FileDescription", "BC Agents")
            .set("CompanyName", "BmLabs")
            .set("LegalCopyright", "MIT");
        res.compile().expect("embed the Windows resources");
    }
}
