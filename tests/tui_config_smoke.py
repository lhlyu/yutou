"""Offline onboarding, private credentials, model persistence, /new and /resume with real PTY input."""
import fcntl
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import re
import secrets
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time

from tui_smoke import Handler


class AuthHandler(Handler):
    expected_key = ''

    def do_POST(self):
        if self.headers.get('Authorization') != 'Bearer ' + self.expected_key:
            self.send_error(401)
            return
        super().do_POST()


class Terminal:
    def __init__(self, root, overrides=None):
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack('HHHH', 30, 120, 0, 0))
        env = {key: value for key, value in os.environ.items() if not key.startswith('YUTOU_')}
        env.update(TERM='xterm-256color', YUTOU_HOME=str(root / 'home'))
        env.update(overrides or {})
        binary = Path(__file__).resolve().parents[1] / 'target/debug/yutou'
        self.proc = subprocess.Popen([str(binary), '--cwd', str(root / 'work')], env=env,
                                     stdin=self.slave, stdout=self.slave, stderr=self.slave)
        self.output = bytearray()

    @property
    def text(self):
        return re.sub(r"\x1b\[[0-?]*[ -/]*[@-~]", "", self.output.decode(errors="replace"))

    def send(self, text):
        os.write(self.master, text.encode())

    def wait(self, predicate, description):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if select.select([self.master], [], [], .03)[0]:
                self.output.extend(os.read(self.master, 65536))
            if predicate():
                return
            if self.proc.poll() is not None:
                raise AssertionError('TUI exited before ' + description)
        raise AssertionError('Timed out: ' + description)

    def close(self):
        self.send('\x04')
        self.wait(lambda: self.proc.poll() is not None, 'clean exit')
        assert self.proc.returncode == 0
        assert termios.tcgetattr(self.slave) == self.original
        os.close(self.master)
        os.close(self.slave)


def main():
    with tempfile.TemporaryDirectory(prefix='yutou-config-') as folder:
        root = Path(folder)
        (root / 'work').mkdir()
        AuthHandler.expected_key = secrets.token_urlsafe(24)
        AuthHandler.requests = []
        server = ThreadingHTTPServer(('127.0.0.1', 0), AuthHandler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        terminal = Terminal(root)
        config = root / 'home/config.toml'
        try:
            terminal.wait(lambda: config.exists() and '保存后记住' in terminal.text, 'first-run settings')
            assert not AuthHandler.requests, 'setup must not call a model'
            base = f'http://127.0.0.1:{server.server_port}/v1'
            terminal.send(base + '\t' + AuthHandler.expected_key + '\t' + 'first-model\t\r')
            terminal.wait(lambda: 'model = "first-model"' in config.read_text(), 'settings saved')
            assert 'base_url = "' + base + '"' in config.read_text()
            assert AuthHandler.expected_key not in config.read_text()
            credentials = root / 'home/credentials.json'
            assert AuthHandler.expected_key in credentials.read_text()
            assert (credentials.stat().st_mode & 0o777) == 0o600
            assert (config.stat().st_mode & 0o777) == 0o600

            def completed(title):
                found = []
                for meta_file in (root / 'home/sessions').glob('*/metadata.json'):
                    meta = json.loads(meta_file.read_text())
                    if meta.get('title') == title:
                        messages = json.loads(meta_file.with_name('transcript.json').read_text())
                        if messages[-1].get('content') == '完成 tui-ok':
                            found.append((meta, messages))
                return found

            terminal.send('firsttask\r')
            terminal.wait(lambda: completed('firsttask'), 'first task')
            first = completed('firsttask')[0][0]['id']
            time.sleep(.1)
            terminal.send('/model\r')
            terminal.wait(lambda: '切换模型' in terminal.text, 'model dialog')
            terminal.send('second-model\r')
            terminal.wait(lambda: 'model = "second-model"' in config.read_text(), 'model remembered')
            terminal.send('/thinking high\r')
            terminal.wait(lambda: 'reasoning_effort = "high"' in config.read_text(), 'thinking level persisted')
            terminal.send('/new\r')
            terminal.wait(lambda: len(list((root / 'home/sessions').iterdir())) == 2, 'new session')
            terminal.send('secondtask\r')
            terminal.wait(lambda: completed('secondtask'), 'second task')
            assert AuthHandler.requests[-1]['model'] == 'second-model'
            assert AuthHandler.requests[-1]['reasoning_effort'] == 'high'
            assert 'firsttask' not in json.dumps(AuthHandler.requests[-1])
            time.sleep(.1)
            terminal.send('/resume\r')
            terminal.wait(lambda: '恢复会话' in terminal.text, 'resume picker')
            terminal.send('\r')
            terminal.wait(lambda: '已恢复会话' in terminal.text, 'session restored')
            count = len(AuthHandler.requests)
            terminal.send('continued\r')
            terminal.wait(lambda: len(AuthHandler.requests) >= count + 2, 'continued task')
            assert 'firsttask' in json.dumps(AuthHandler.requests[-1])
            assert 'secondtask' not in json.dumps(AuthHandler.requests[-1])
            time.sleep(.1)
            count = len(AuthHandler.requests)
            terminal.send('/keymaps\r')
            terminal.wait(lambda: '快捷键' in terminal.text and 'Ctrl-U' in terminal.text, 'keymaps command')
            assert len(AuthHandler.requests) == count
            terminal.close()
            assert AuthHandler.expected_key.encode() not in terminal.output, 'key was visible in terminal output'

            terminal = Terminal(root, {'YUTOU_MODEL': 'stale-model',
                                       'YUTOU_BASE_URL': 'http://127.0.0.1:9/v1',
                                       'YUTOU_API_KEY': secrets.token_urlsafe(20)})
            terminal.wait(lambda: b'Message' in terminal.output, 'restart with saved settings over stale environment')
            terminal.send('restarttask\r')
            terminal.wait(lambda: completed('restarttask'), 'saved credentials used after restart')
            assert AuthHandler.requests[-1]['model'] == 'second-model'
            time.sleep(.1)
            terminal.send('/model third-model\r')
            terminal.wait(lambda: 'model = "third-model"' in config.read_text(), 'direct model command saved')
            terminal.send('/resume ' + first + '\r')
            terminal.wait(lambda: 'model = "second-model"' in config.read_text(), 'resume ID restores configuration')
            terminal.send('/config\r')
            terminal.wait(lambda: '保存后记住' in terminal.text, 'settings reopened')
            before = config.read_text()
            terminal.send('not-a-url\r')
            terminal.wait(lambda: b'Invalid base_url' in terminal.output, 'invalid settings rejected')
            assert config.read_text() == before
            terminal.send('\x1b')
            time.sleep(.1)
            terminal.close()
            for path in (root / 'home/sessions').glob('*/*.json'):
                assert AuthHandler.expected_key not in path.read_text(), 'key entered session history'
            assert AuthHandler.expected_key.encode() not in terminal.output
            print('TUI config: first-run setup, masked credentials, persistence, /model, /new and /resume passed')
        finally:
            if terminal.proc.poll() is None:
                terminal.proc.terminate()
                terminal.proc.wait(timeout=5)
            server.shutdown()
            server.server_close()


if __name__ == '__main__':
    main()
