"""Offline real mouse tests for tool folding and clipboard selection; never touch the user's clipboard."""
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
import tempfile
import threading
import time

from terminal_screen import Screen
from tui_config_smoke import Terminal
from tui_smoke import Handler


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
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        terminal = Terminal(root, {'YUTOU_MODEL': 'fake', 'YUTOU_API': 'chat',
            'YUTOU_BASE_URL': f'http://127.0.0.1:{server.server_port}/v1',
            'YUTOU_API_KEY_ENV': 'YUTOU_OFFLINE_TEST_KEY',
            'PATH': str(fake_bin) + os.pathsep + os.environ['PATH'], 'TEST_CLIPBOARD': str(clipboard)})

        def screen():
            return Screen(120, 30).parse(terminal.output)

        def click_summary():
            lines = screen()
            row = next(i + 1 for i, line in enumerate(lines) if '82 lines' in line)
            terminal.send(f'\x1b[<0;3;{row}M\x1b[<0;3;{row}m')

        try:
            terminal.wait(lambda: b'Message' in terminal.output, 'startup')
            terminal.send('scroll\r')
            terminal.wait(lambda: any('82 lines' in line for line in screen()), 'collapsed tool record')
            time.sleep(.1)
            assert not any('scroll-line-001' in line for line in screen())
            assert not any('scroll-line-002' in line for line in screen())
            assert sum('82 lines' in line for line in screen()) == 1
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
            terminal.send('\x1b')
            time.sleep(.1)
            click_summary()
            terminal.wait(lambda: not any('scroll-line-002' in line for line in screen()), 'mouse collapse')
            assert not any('scroll-line-080' in line for line in screen())
            transcript = next((root / 'home/sessions').glob('*/transcript.json'))
            assert 'scroll-line-080' in transcript.read_text(), 'folding changed model history'
            terminal.close()
            print('TUI tools: collapsed preview, line count, click expand/collapse, drag copy and Ctrl-C passed')
        finally:
            if terminal.proc.poll() is None:
                terminal.proc.terminate()
                terminal.proc.wait(timeout=5)
            server.shutdown()
            server.server_close()


if __name__ == '__main__':
    main()
