//! Gives hexctrl.exe its icon.

fn main() {
    println!("cargo:rerun-if-changed=packaging/hexctrl.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("packaging/hexctrl.ico");
        resource.compile().expect("cannot embed the icon");
    }
}
