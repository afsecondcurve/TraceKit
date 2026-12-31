# TraceKit

Windows / macOS 本地日志诊断工具。当前为首个开发版：Rust + Tauri 2、Vue 3、SQLite。没有预置工作区，也不要求先配置模型。

## 运行

安装 [Tauri 2 桌面开发依赖](https://v2.tauri.app/start/prerequisites/)、Rust stable、Node.js 24。Windows 正式开发建议使用 MSVC、Windows SDK 和 WebView2；macOS 安装 Xcode 命令行工具。

```sh
npm ci
npm run tauri dev
```

仅运行 `npm run dev` 没有桌面 IPC。检查与构建：

```sh
npm test
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run tauri build -- --no-bundle
```

## 首次验收

1. 把 `examples/demo.log.txt` 复制为本地 `demo.log`（末尾保留换行）。新建工作区，选择源码文件夹和这个日志文件。当前仅记录源码路径，不读取代码、不执行项目命令。
2. 点击立即扫描。应显示 2 个问题组，其中 User 异常计数为 2。再次扫描不应重复累计。历史时间及最近发现时间为本机扫描时间，非日志时间戳。
3. 进入详情，标记已解决。返回后默认隐藏，筛选“仅已解决”可重新打开。追加同类错误行后扫描会再次显示该问题。
4. 可选：在全局设置输入 OpenAI 兼容的 Base URL（如 `https://api.deepseek.com/v1`）、模型 ID 和密钥。本机回环地址允许 HTTP。仅点击「请求 AI 分析」时才向 `/chat/completions` 发送当前预览的日志证据及分析提示，不发送源码。不支持其他协议或自动工具调用。

## 数据边界

- 仅处理本地 UTF-8 `.log`，按行识别常见英文错误等级与异常。每批至多 8 MiB 或 500 组；按界面提示继续扫描。未换行的尾行保留至下一次；超长行会报错。文件缩短或游标前 512 字节变化时从头读，不能保证复杂轮转不重不漏。
- 规则脱敏可能遗漏。发送前需逐条核对，勿处理不适合存储或外发的机密日志。系统凭据库存 API Key；SQLite 保存路径、网关、模型名、处理过的异常摘要、模型输出及历史，未额外加密。删除工作区级联删除相关记录，不删除原文件。界面显示最近 100 条扫描记录。
- 尚未实现 SFTP/FTP、自动调度、托盘、线上版本探测、源码上下文检索、补丁与回滚。暂不发布签名安装包。
