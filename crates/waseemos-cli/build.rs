fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/waseemos.rc");
        println!("cargo:rerun-if-changed=assets/waseemos.ico");
        embed_resource::compile("assets/waseemos.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Windows branding resource compilation failed");
    }
}
