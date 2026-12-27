fn main() {
    println!("cargo:rerun-if-changed=../app/build/icon.ico");
    println!("cargo:rerun-if-changed=app.rc");
    #[cfg(windows)]
    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("嵌入应用图标资源失败");
}
