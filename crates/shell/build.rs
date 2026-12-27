//! Gives the program its icon, its manifest and what Explorer says about it.
fn main() {
    println!("cargo:rerun-if-changed=res");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("res/smooth-glass.ico")
        .set_manifest_file("res/smooth-glass.manifest")
        .set("ProductName", "Smooth Glass")
        .set("FileDescription", "Smooth Glass")
        .set("CompanyName", "Smooth Glass contributors")
        .set("OriginalFilename", "smooth-glass.exe")
        .set("InternalName", "smooth-glass")
        .set("LegalCopyright", "Smooth Glass contributors, GPL-3.0");
    if let Err(e) = r.compile() {
        // The program works without it, for those who build without the resource compiler.
        println!("cargo:warning=no icon: {e}");
    }
}
