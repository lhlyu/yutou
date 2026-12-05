"""Offline PTY checks for file completion, directory scoping, and submitted paths."""
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import threading
import time

from terminal_screen import Screen


class Handler(BaseHTTPRequestHandler):
    requests = []

    def log_message(self, *args):
        pass

    def do_POST(self):
        self.requests.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
        data = json.dumps({'choices': [{'message': {'role': 'assistant', 'content': 'completion-ok'},
                                       'finish_reason': 'stop'}]}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    binary = Path(__file__).resolve().parents[1] / 'target/debug/yutou'
    with tempfile.TemporaryDirectory(prefix='yutou-completion-') as folder:
        root = Path(folder)
        (root / 'home').mkdir()
        (root / '.gitignore').write_text('ignored/\nhome/\n')
        (root / 'ignored').mkdir()
        (root / 'ignored/hidden.rs').write_text('must not appear')
        package = root / 'node_modules/pkg'
        package.mkdir(parents=True)
        for index in range(2000):
            (package / f'dep-{index:04}.js').write_text('dependency')
        (root / '中文 目录').mkdir()
        (root / '中文 目录/唯一.rs').write_text('file content must not be attached')
        (root / 'src').mkdir()
        for index in range(25):
            (root / f'src/candidate-{index:02}.rs').write_text('source')
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 100, 0, 0))
        env = {**os.environ, 'TERM': 'xterm-256color', 'COLUMNS': '100', 'LINES': '24', 'YUTOU_HOME': str(root / 'home'),
               'YUTOU_API_KEY_ENV': 'YUTOU_COMPLETION_TEST_KEY', 'YUTOU_COMPLETION_TEST_KEY': 'offline',
               'YUTOU_MODEL': 'fake', 'YUTOU_API': 'chat',
               'YUTOU_BASE_URL': f'http://127.0.0.1:{server.server_port}/v1'}
        env.pop('YUTOU_CONFIG', None)
        def attach_terminal():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        proc = subprocess.Popen([str(binary), '--cwd', folder], stdin=slave, stdout=slave,
                                stderr=slave, env=env, preexec_fn=attach_terminal)
        output = bytearray()

        def pump():
            if select.select([master], [], [], .03)[0]:
                try:
                    output.extend(os.read(master, 65536))
                except OSError:
                    pass

        dimensions = (100, 24)

        def screen():
            return '\n'.join(Screen(*dimensions).parse(output))

        def wait(predicate, description):
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                pump()
                if predicate():
                    return
                assert proc.poll() is None, output.decode(errors='replace')[-2000:]
            raise AssertionError(f'Timed out: {description}\n{screen()}\n{bytes(output[-1800:])!r}')

        def type_text(text):
            os.write(master, text.encode())

        try:
            wait(lambda: 'Ready' in screen(), 'initial draw')
            type_text('@node')
            wait(lambda: '› node_modules/' in screen(), 'large directory entry')
            assert 'dep-0000' not in screen(), 'global search descended into node_modules'
            os.write(master, b'\t')
            wait(lambda: '› node_modules/pkg/' in screen(), 'browse dependency directory')
            os.write(master, b'\t')
            wait(lambda: '› node_modules/pkg/dep-' in screen(), 'browse explicitly selected package')
            assert not Handler.requests, 'directory completion submitted a task'
            os.write(master, b'\x1b')
            wait(lambda: '@ 文件' not in screen(), 'Esc dismisses candidate popup')
            os.write(master, b'\x15')
            type_text('@ignored/')
            wait(lambda: '没有匹配' in screen(), 'explicit ignored directory stays excluded')
            assert 'hidden.rs' not in screen()
            os.write(master, b'\x15')
            type_text('@candidate')
            wait(lambda: '› src/candidate-00.rs' in screen(), 'file name search')
            os.write(master, b'\x1b[B\x1b[B')
            wait(lambda: '› src/candidate-02.rs' in screen(), 'arrow selection')
            os.write(master, b'\t')
            wait(lambda: '@src/candidate-02.rs' in screen() and '@ 文件' not in screen(), 'Tab inserts selected path')
            assert not Handler.requests
            os.write(master, '\x15\x1b[200~@中文\x1b[201~'.encode())
            wait(lambda: '@中文' in screen(), 'bracketed paste')
            until = time.monotonic() + .2
            while time.monotonic() < until:
                pump()
            assert '@ 文件' not in screen(), 'pasted @ unexpectedly triggered completion'
            os.write(master, b'\x15')
            type_text('@中文')
            wait(lambda: '› 中文 目录/' in screen(), 'Unicode directory')
            os.write(master, b'\t')
            wait(lambda: '› 中文 目录/唯一.rs' in screen(), 'quoted directory scope')
            os.write(master, b'\r')
            wait(lambda: '@"中文 目录/唯一.rs"' in screen() and '@ 文件' not in screen(), 'Enter accepts candidate')
            assert not Handler.requests, 'first Enter submitted rather than completing'
            os.write(master, b'\r')
            wait(lambda: bool(Handler.requests), 'second Enter submits')
            assert Handler.requests[0]['messages'][-1]['content'] == '@"中文 目录/唯一.rs" '
            wait(lambda: 'completion-ok' in screen(), 'model reply')
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 9, 24, 0, 0))
            dimensions = (24, 9)
            os.kill(proc.pid, signal.SIGWINCH)
            os.write(master, (b'line\x1b[13;2u' * 12) + b'@')
            wait(lambda: '@ 文件' in screen() and '› src/' in screen(),
                 'multiline input still leaves a visible candidate after resize')
            assert Screen(*dimensions).parse(output)[5].strip() == '@'
            assert len(Handler.requests) == 1, 'multiline editing submitted a task'
            os.write(master, b'\x1b')
            wait(lambda: '@ 文件' not in screen(), 'dismiss popup in the small terminal')
            os.write(master, b'\x15\x04')
            wait(lambda: proc.poll() is not None, 'clean exit')
            assert proc.returncode == 0
            assert b'\x1b[?1049l' in output, 'alternate screen was not restored'
            assert b'\x1b[?1000l' in output, 'mouse capture was not restored'
            print('TUI completion PTY: large-directory scoping, ignore rules, arrows, Tab, Esc, paste, Unicode quotes path-only submission and multiline resize passed')
        finally:
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
                proc.wait(timeout=5)
            os.close(master)
            os.close(slave)
            server.shutdown()
            server.server_close()


if __name__ == '__main__':
    main()
