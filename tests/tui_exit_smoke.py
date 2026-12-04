"""Check Ctrl-D returns to an interactive shell with usable input and restored terminal state."""
import fcntl
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
import pty
import select
import shlex
import struct
import subprocess
import tempfile
import termios
import threading
import time

from tui_smoke import Handler


def check_exit(binary, root, base_url, running, resized):
    root.mkdir()
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 28, 110, 0, 0))
    env = {key: value for key, value in os.environ.items() if not key.startswith('YUTOU_')}
    env.update(TERM='xterm-256color', PS1='shell-ready> ', YUTOU_HOME=str(root / 'home'),
               YUTOU_MODEL='fake', YUTOU_API='chat', YUTOU_BASE_URL=base_url,
               YUTOU_API_KEY_ENV='YUTOU_OFFLINE_TEST_KEY')

    def session():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    proc = subprocess.Popen(['bash', '--noprofile', '--norc', '-i'], cwd=root, env=env,
                            stdin=slave, stdout=slave, stderr=slave, preexec_fn=session)
    output = bytearray()

    def pump():
        if select.select([master], [], [], .03)[0]:
            output.extend(os.read(master, 65536))

    def wait(predicate, description):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            pump()
            if predicate():
                return
            if proc.poll() is not None:
                raise AssertionError('Shell exited before ' + description)
        raise AssertionError('Timed out: ' + description)

    try:
        wait(lambda: b'shell-ready> ' in output, 'initial shell prompt')
        shell_mode = termios.tcgetattr(slave)
        os.write(master, (shlex.quote(str(binary)) + '\n').encode())
        wait(lambda: b'Message' in output, 'TUI startup')
        if running:
            os.write(master, b'sleep\r')
            wait(lambda: (root / 'started').exists(), 'tool execution')
        if resized:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 16, 70, 0, 0))
        os.write(master, b'\x1b[100;5u' if running else b'\x04')
        wait(lambda: output.count(b'shell-ready> ') >= 2, 'shell prompt after Ctrl-D')
        assert termios.tcgetattr(slave) == shell_mode, 'shell input mode was not restored'
        assert output.count(b'\x1b[<1u') == 1, 'keyboard protocol was restored more than once'
        start = output.rfind(b'\x1b[?1006l')
        end = output.rfind(b'\x1b[?1049l')
        assert start >= 0 and end > start, 'mouse capture or alternate screen was not restored'
        cleanup = output[start:end]
        assert b'\x1b[0m' in cleanup, 'text attributes and colors were not reset during cleanup'
        os.write(master, b"printf 'shell-check:%s\\n' ok\r")
        wait(lambda: b'shell-check:ok\r\n' in output, 'shell input and newline handling after exit')
        if running:
            assert not (root / 'escaped').exists(), 'tool survived Ctrl-D'
        os.write(master, b'exit\r')
        deadline = time.monotonic() + 5
        while proc.poll() is None and time.monotonic() < deadline:
            pump()
        assert proc.poll() == 0, 'shell did not exit cleanly'
    finally:
        os.close(master)
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        os.close(slave)


def main():
    binary = Path(__file__).resolve().parents[1] / 'target/debug/yutou'
    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(prefix='yutou-exit-') as folder:
            root = Path(folder)
            for running, resized in [(False, False), (False, True), (True, True)]:
                check_exit(binary, root / f'{running}-{resized}',
                           f'http://127.0.0.1:{server.server_port}/v1', running, resized)
        print('TUI exit: idle, resized, running tool, legacy/enhanced Ctrl-D and shell input passed')
    finally:
        server.shutdown()
        server.server_close()


if __name__ == '__main__':
    main()
