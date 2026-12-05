# yutou · 芋头

轻量终端编程助手，让大模型帮你阅读项目、修改代码和运行测试。

## 功能

- 阅读和修改项目，执行命令与测试。
- 支持图片输入、流式回复和 Markdown 展示。
- 支持 OpenAI、Anthropic 及兼容网关，可切换模型。
- 保存和恢复会话，自动加载项目规则。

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

也可以直接执行任务，将完成的回复输出到终端或文件：

```bash
yutou -p '检查这个项目的测试情况' > result.txt
```

命令行模式在每条回复完成后输出正文，执行进度和错误写入 stderr；交互界面支持流式显示。

| 指令 | 功能 |
| --- | --- |
| `/config` | 配置 |
| `/model` | 切换模型 |
| `/resume` | 恢复会话 |
| `/new` | 新会话 |
| `/copy` | 复制最近一条模型回复 |
| `/keymaps` | 快捷键 |
| `/exit` | 退出 |
