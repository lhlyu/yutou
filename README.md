# yutou · 芋头

Rust 编写的轻量终端编程助手，让大模型通过 bash 阅读项目、修改代码和运行测试。

## 功能

- 暗色 TUI，支持流式回复、Markdown 和中文输入。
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

命令以当前用户权限执行，没有内置沙箱。
