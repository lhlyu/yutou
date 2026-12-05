"""Offline real mouse tests for tool folding and clipboard selection; never touch the user's clipboard."""
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import tempfile
import threading
import time

from terminal_screen import Screen
from tui_config_smoke import Terminal
from tui_smoke import Handler


class CopyHandler(Handler):
    final_text = '# Summary\n\n**复制完整回复**\n\n```rust\nlet value = 1;\n```\n'


def main():
    with tempfile.TemporaryDirectory(prefix='yutou-tools-') as folder:
        root = Path(folder)
        (root / 'work').mkdir()
        fake_bin = root / 'bin'
        fake_bin.mkdir()
        clipboard = root / 'clipboard'
        for name in ['pbcopy', 'wl-copy', 'xclip', 'xsel']:
            command = fake_bin / name
            command.write_text('#!/bin/sh\ncat > "$TEST_CLIPBOARD"\n')
            command.chmod(0o700)
        Handler.requests = []
        server = ThreadingHTTPServer(('127.0.0.1', 0), CopyHandler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        terminal = Terminal(root, {'YUTOU_MODEL': 'fake', 'YUTOU_API': 'chat',
            'YUTOU_BASE_URL': f'http://127.0.0.1:{server.server_port}/v1',
            'YUTOU_API_KEY_ENV': 'YUTOU_OFFLINE_TEST_KEY',
            'PATH': str(fake_bin) + os.pathsep + os.environ['PATH'], 'TEST_CLIPBOARD': str(clipboard)})

        def screen():
            return Screen(120, 30).parse(terminal.output)

        def click_summary():
            lines = screen()
            row = next(i + 1 for i, line in enumerate(lines) if '工具 · bash · 82 行' in line)
            terminal.send(f'\x1b[<0;3;{row}M\x1b[<0;3;{row}m')

        try:
            terminal.wait(lambda: b'Ready' in terminal.output, 'startup')
            terminal.send('/help\r')
            terminal.wait(lambda: '/copy' in terminal.text, 'copy command in help')
            terminal.send('/copy\r')
            terminal.wait(lambda: any('还没有可复制的模型回复' in line for line in screen()),
                          'copy reports missing assistant reply')
            assert not clipboard.exists(), 'empty copy changed the clipboard'
            assert not Handler.requests, 'copy or help triggered a model request'
            terminal.send('scroll\r')
            terminal.wait(lambda: any('工具 · bash · 82 行' in line for line in screen()), 'collapsed tool record')
            transcript = next((root / 'home/sessions').glob('*/transcript.json'))
            terminal.wait(lambda: json.loads(transcript.read_text())[-1].get('content') == CopyHandler.final_text,
                          'final assistant reply saved')
            terminal.wait(lambda: any('复制完整回复' in line for line in screen()),
                          'final reply drawn before reading mouse coordinates')
            assert not any('scroll-line-001' in line for line in screen())
            assert not any('scroll-line-002' in line for line in screen())
            assert sum('工具 · bash · 82 行' in line for line in screen()) == 1
            click_summary()
            terminal.wait(lambda: any('scroll-line-002' in line for line in screen()), 'mouse expansion')
            lines = screen()
            row = next(i + 1 for i, line in enumerate(lines) if 'scroll-line-001' in line)
            column = lines[row - 1].index('scroll-line-001') + 1
            end = column + len('scroll-line-001') - 1
            requests = len(Handler.requests)
            terminal.send(f'\x1b[<0;{column};{row}M\x1b[<32;{end};{row}M\x1b[<0;{end};{row}m')
            terminal.wait(lambda: clipboard.exists(), 'clipboard write after drag')
            assert clipboard.read_text() == 'scroll-line-001'
            clipboard.unlink()
            terminal.send('\x03')
            terminal.wait(lambda: clipboard.exists(), 'Ctrl-C copies selection')
            assert clipboard.read_text() == 'scroll-line-001'
            assert len(Handler.requests) == requests
            history = transcript.read_text()
            summary_row = next(i for i, line in enumerate(screen()) if '工具 · bash · 82 行' in line)
            clipboard.write_text('copy-command-sentinel')
            terminal.send('/copy\r')
            terminal.wait(lambda: clipboard.read_text() == CopyHandler.final_text,
                          'copy preserves the full Markdown reply')
            terminal.wait(lambda: any('已复制最后一条模型回复' in line for line in screen()),
                          'copy success shown in the input title')
            assert next(i for i, line in enumerate(screen()) if '工具 · bash · 82 行' in line) == summary_row, 'copy moved the viewport'
            assert transcript.read_text() == history, 'copy changed model history'
            assert len(Handler.requests) == requests, 'copy triggered a model request'
            terminal.send('\x1b')
            time.sleep(.1)
            click_summary()
            terminal.wait(lambda: not any('scroll-line-002' in line for line in screen()), 'mouse collapse')
            assert not any('scroll-line-080' in line for line in screen())
            assert 'scroll-line-080' in transcript.read_text(), 'folding changed model history'
            messages = json.loads(transcript.read_text())
            messages.extend([
                {'role': 'user', 'content': 'later user text'},
                {'role': 'assistant', 'content': None, 'tool_calls': [
                    {'id': 'later-call', 'type': 'function', 'function':
                     {'name': 'bash', 'arguments': '{"command":"pwd"}'}}]},
                {'role': 'tool', 'tool_call_id': 'later-call', 'content': 'later tool output'},
            ])
            transcript.write_text(json.dumps(messages, ensure_ascii=False))
            terminal.send('/new\r')
            terminal.wait(lambda: len(list((root / 'home/sessions').iterdir())) == 2, 'new session')
            terminal.send('/copy\r')
            terminal.wait(lambda: any('还没有可复制的模型回复' in line for line in screen()),
                          'new session has no reply to copy')
            assert clipboard.read_text() == CopyHandler.final_text, 'empty copy overwrote clipboard'
            terminal.send('/resume ' + transcript.parent.name + '\r')
            terminal.wait(lambda: any('已恢复会话' in line for line in screen()), 'session restored')
            clipboard.write_text('restored-copy-sentinel')
            terminal.send('/copy\r')
            terminal.wait(lambda: clipboard.read_text() == CopyHandler.final_text,
                          'restored copy skips user, tool output and empty assistant messages')
            assert len(Handler.requests) == requests, 'copy after resume triggered a model request'
            terminal.close()
            print('TUI tools: folding, drag copy, /copy Markdown, empty session and restored reply passed')
        finally:
            if terminal.proc.poll() is None:
                terminal.proc.terminate()
                terminal.proc.wait(timeout=5)
            server.shutdown()
            server.server_close()


if __name__ == '__main__':
    main()
