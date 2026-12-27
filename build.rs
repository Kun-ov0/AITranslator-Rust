fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/Icon.ico");
    // Windows 下把应用图标写入可执行文件资源（资源 ID 1），
    // 供资源管理器、任务栏以及 GPUI 窗口类（LoadImageW 读取 ID 1）使用。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("app.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("嵌入应用图标失败");
    }
}
