# AITranslator

#### 介绍
使用大语言模型来翻译文件的图形化UI软件，目前支持以下类型文件的翻译
1. MTool导出的json格式的待翻译文件
2. Translator++导出的包含csv文件的文件夹
3. srt字幕文件
4. txt文本文件

#### Rust + GPUI 版本
本项目重构自原 WPF 版本 [AITranslator](https://github.com/jxq1997216/AITranslator)，使用 Rust + GPUI（gpuicn 组件库）实现，原 WPF 源码已从本仓库中移除。

- 环境：nightly Rust（`rust-toolchain.toml` 已固定工具链）与 Windows MSVC 构建工具。
- 构建运行：在仓库根目录执行 `cargo run --release`（调试构建使用 `cargo run`）。
- 数据目录：首次运行会在可执行文件所在目录释放内置的 `模板/` 与 `加载器/` 配置，任务数据保存在 `翻译数据/`，基础配置保存在 `Config.json`；可用环境变量 `AI_TRANSLATOR_HOME` 指定其他数据目录。
- 本地模型：通过 `llama-server` 子进程运行 GGUF 模型，请将 `llama-server(.exe)` 放入可执行文件目录或加入 `PATH`，然后在「模型与接口」页选择模型并加载；也可以切换到 OpenAI 兼容接口连接已有服务。
- 与旧版 WPF 实现的差异：不执行 C# 脚本（内置解析随附的清理与校验规则），不包含邮件通知与自动更新检查。

#### 使用说明
1.  打开此软件
2.  使用内置加载器加载GGUF模型 Or 设置好OpenAI接口参数
3.  新建翻译任务
4.  配置翻译任务的翻译选项
5.  开始翻译，并等待任务完成
6.  如果存在翻译失败的文本，请手动翻译失败部分，并合并翻译结果

#### 参与贡献
1.  Fork 本仓库
2.  新建 Develop_xxx 分支
3.  提交代码
4.  新建 Pull Request

#### 感谢
感谢smzh提供的python翻译脚本用于学习

#### 参考项目
- [MTool-Translator](https://github.com/WWWee80/MTool-Translator)：并发翻译、失败流转与退避重试等逻辑参考了该项目的实现

#### 开源声明
项目使用到了以下开源库
- [gpui / gpui-pre](https://github.com/zed-industries/zed)（GPUI 框架）
- [gpuicn](https://crates.io/crates/gpuicn)（GPUI 组件库）
- [gpui-kit](https://crates.io/crates/gpui-kit)
- [gpui-icons](https://crates.io/crates/gpui-icons)（Lucide 图标）
- [reqwest](https://github.com/seanmonstar/reqwest)
- [tokio](https://github.com/tokio-rs/tokio)
- [serde](https://github.com/serde-rs/serde) / [serde_json](https://github.com/serde-rs/json)
- [regex](https://github.com/rust-lang/regex)
- [rfd](https://github.com/PolyMeilex/rfd)
- [include_dir](https://github.com/Michael-F-Bryan/include_dir)
- 界面字体：[MiSans](https://hyperos.mi.com/font)（小米）

## License
本项目基于[GPL-3.0 License](LICENSE)发布，您如果基于此项目进行修改和分发，必须保持开源
