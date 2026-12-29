fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/rtools.ico");
        winresource::WindowsResource::new()
            .set_icon("assets/rtools.ico")
            .compile()
            .expect("failed to embed the rtools icon");
    }
}
