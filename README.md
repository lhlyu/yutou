# yutou · 芋头

Rust 编写的轻量终端编程助手，让大模型通过 bash 阅读项目、修改代码和运行测试。

## 功能

- 暗色 TUI，支持流式回复和中文输入，用户、工具、模型文字分别使用蓝、绿、白色。
- 任务进行时显示当前阶段、动画和耗时，区分等待响应、思考、生成命令与执行命令。
- 输入框最多显示 13 行正文，Enter 发送，Shift-Enter 换行（需要终端支持），也可使用 Alt-Enter。
- Markdown 支持按单词换行、列表悬挂缩进、连续引用线、保留空行的代码块和自适应表格；中文与 emoji 按终端显示宽度排版。
- 支持从系统剪贴板粘贴图片，发送图文或纯图片消息，图片随会话保存和恢复。
- 支持 OpenAI、Anthropic 及兼容网关，在界面中配置并切换模型。
- 保存和恢复会话，展示 Git 分支与 token 用量，支持随时停止任务。

## 安装

需要 Rust stable 和 bash，支持 macOS、Linux。

```bash
cargo install --path . --locked
```

## 使用

```bash
cd /path/to/your/project
yutou
```

首次启动填写网关、密钥和模型，保存后自动记住。

| 指令 | 功能 |
| --- | --- |
| `/config` | 配置 |
| `/model` | 切换模型 |
| `/resume` | 恢复会话 |
| `/new` | 新会话 |
| `/keymaps` | 快捷键 |
| `/exit` | 退出 |
