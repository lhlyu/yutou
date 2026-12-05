"""Offline PTY checks: Unicode input, real tool execution, cancellation, resize, and terminal restoration."""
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
    final_text = '完成 tui-ok'
    progress_release = threading.Event()

    def log_message(self, *args):
        pass

    def do_GET(self):
        data = json.dumps({"data": [{"id": model, "context_window": 1000000} for model in
                                   ["fake", "first-model", "second-model", "third-model"]]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.requests.append(body)
        last = body['messages'][-1]
        if last['role'] == 'user' and last['content'] == 'progress':
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            frames = [
                {'choices': [{'delta': {'reasoning_content': 'private reasoning'}}]},
                {'choices': [{'delta': {'tool_calls': [{'index': 0, 'id': 'progress_call',
                    'function': {'name': 'bash', 'arguments': '{"command":"printf tui-progress'}}]}}]},
            ]
            for frame in frames:
                self.progress_release.clear()
                self.wfile.write(('data: ' + json.dumps(frame) + '\n\n').encode())
                self.wfile.flush()
                if not self.progress_release.wait(timeout=10):
                    return
            final = {'choices': [{'delta': {'tool_calls': [{'index': 0,
                'function': {'arguments': ' > progress.txt"}'}}]}, 'finish_reason': 'tool_calls'}]}
            self.wfile.write(('data: ' + json.dumps(final) + '\n\ndata: [DONE]\n\n').encode())
            self.wfile.flush()
            return
        if last['role'] == 'tool':
            message = {'role': 'assistant', 'content': self.final_text}
        else:
            sleeping = 'sleep' in last['content']
            command = ('printf started > started; sleep 30; printf escaped > escaped'
                       if sleeping else 'printf tui-ok > tui.txt; cat tui.txt')
            if 'scroll' in last['content']:
                command = "for i in {1..80}; do printf 'scroll-line-%03d\\n' \"$i\"; done"
            message = {'role': 'assistant', 'content': '执行命令', 'tool_calls': [{
                'id': 'call_' + str(len(self.requests)), 'type': 'function',
                'function': {'name': 'bash', 'arguments': json.dumps({'command': command})}}]}
        reply = {'choices': [{'message': message,
                              'finish_reason': 'tool_calls' if message.get('tool_calls') else 'stop'}],
                 'usage': {'prompt_tokens': 1000, 'completion_tokens': 50,
                           'prompt_tokens_details': {'cached_tokens': 900}, 'cost': .002}}
        data = json.dumps(reply, ensure_ascii=False).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    binary = Path(__file__).resolve().parents[1] / 'target/debug/yutou'
    with tempfile.TemporaryDirectory(prefix='yutou-tui-') as folder:
        root = Path(folder)
        (root / 'home').mkdir()
        (root / 'home/AGENTS.md').write_text('global startup instructions')
        (root / 'AGENTS.md').write_text('project startup instructions')
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 28, 110, 0, 0))
        env = {**os.environ, 'TERM': 'xterm-256color', 'YUTOU_HOME': str(root / 'home'),
               'YUTOU_API_KEY_ENV': 'YUTOU_OFFLINE_TEST_KEY', 'YUTOU_MODEL': 'fake', 'YUTOU_API': 'chat',
               'YUTOU_BASE_URL': f'http://127.0.0.1:{server.server_port}/v1'}
        env.pop('YUTOU_CONFIG', None)
        proc = subprocess.Popen([str(binary), '--cwd', folder], stdin=slave, stdout=slave, stderr=slave, env=env)
        output = bytearray()

        def pump():
            if select.select([master], [], [], .03)[0]:
                try:
                    output.extend(os.read(master, 65536))
                except OSError:
                    pass

        def wait(predicate, description):
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                pump()
                if predicate():
                    return
                if proc.poll() is not None:
                    raise AssertionError('TUI exited: ' + output.decode(errors='replace')[-2000:])
            raise AssertionError('Timed out: ' + description)

        try:
            wait(lambda: b'Ready' in output, 'initial draw')
            sources = [str(root / 'home/AGENTS.md'), str(root.resolve() / 'AGENTS.md')]
            wait(lambda: all(label in '\n'.join(Screen(110, 28).parse(output))
                             for label in ['[Context]', sources[0], '  AGENTS.md',
                                           '芋头 yutou v', '/help 指令', 'Alt-Enter 换行']),
                 'startup help and loaded AGENTS.md files shown before the first message')
            assert not Handler.requests, 'startup instructions triggered a model request'
            assert b'\x1b[49m' in output, 'terminal default background was not rendered'
            assert b'48;2;15;17;23' not in output, 'fixed dark background was rendered'
            assert b'38;2;148;148;148' in output, 'startup text was not rendered in the muted UI color'
            assert any(line.startswith('─── Ready') for line in Screen(110, 28).parse(output)), 'input border or status was not drawn'
            assert b'\x1b[?1000h' in output and b'\x1b[?1006h' in output, 'mouse capture was not enabled'
            assert b'\x1b[>3u' in output, 'enhanced keyboard reporting and event types were not enabled'
            os.write(master, '你好a'.encode() + b'\x7f\x1b[13;2u' + '第二行'.encode())
            wait(lambda: any('你好' in line for line in Screen(110, 28).parse(output))
                 and any('第二行' in line for line in Screen(110, 28).parse(output)), 'Shift-Enter inserted a newline')
            assert b'38;2;240;244;248' in output, 'input text was not rendered in the body color'
            assert not Handler.requests, 'Shift-Enter submitted the message'
            os.write(master, b'\r')
            wait(lambda: len(Handler.requests) >= 2, 'tool result sent to model')
            assert b'48;2;53;55;60' in output, 'submitted user message background was not drawn'
            wait(lambda: (root / 'tui.txt').exists(), 'command executed')
            assert Handler.requests[0]['messages'][-1]['content'] == '你好\n第二行'
            prompt = Handler.requests[0]['messages'][0]['content']
            assert all(path in prompt for path in sources), 'displayed paths differ from injected instructions'
            assert 'global startup instructions' in prompt and 'project startup instructions' in prompt
            transcript = next((root / 'home/sessions').glob('*/transcript.json'))
            wait(lambda: json.loads(transcript.read_text())[-1].get('content') == '完成 tui-ok', 'final reply saved')
            assert b'38;2;240;244;248' in output, 'model text color changed'
            time.sleep(.1)
            os.write(master, b'progress\r')
            wait(lambda: any('模型正在思考' in line for line in Screen(110, 28).parse(output)),
                 'reasoning activity shown before any reply text')
            screen = Screen(110, 28).parse(output)
            assert sum(line.count('模型正在思考') for line in screen) == 1, 'reasoning status was duplicated'
            assert any(line.startswith('─── ') and '模型正在思考' in line and 'Esc' in line
                       for line in screen), 'activity was not shown in the input title'
            activity = next(line for line in screen if 'Esc' in line)
            wait(lambda: any('Esc' in line and line != activity
                             for line in Screen(110, 28).parse(output)), 'waiting indicator animated')
            assert 'private reasoning' not in '\n'.join(Screen(110, 28).parse(output))
            assert not (root / 'progress.txt').exists()
            Handler.progress_release.set()
            wait(lambda: any('正在生成工具命令' in line for line in Screen(110, 28).parse(output)),
                 'tool generation activity shown before arguments complete')
            assert sum(line.count('正在生成工具命令') for line in Screen(110, 28).parse(output)) == 1, 'tool generation status was duplicated'
            assert not (root / 'progress.txt').exists(), 'partial tool arguments were executed'
            Handler.progress_release.set()
            wait(lambda: (root / 'progress.txt').exists()
                 and json.loads(transcript.read_text())[-1].get('content') == '完成 tui-ok',
                 'complete streamed command executed')
            wait(lambda: all('Esc 停止' not in line for line in Screen(110, 28).parse(output)),
                 'activity cleared after completion')
            time.sleep(.1)
            Handler.final_text = '完成 scroll-ok'
            os.write(master, b'scroll\r')
            wait(lambda: any('scroll-line-080' in (m.get('content') or '')
                             for m in json.loads(transcript.read_text()))
                 and json.loads(transcript.read_text())[-1].get('content') == Handler.final_text, 'long history')
            wait(lambda: any('工具 · bash · 82 行' in line for line in Screen(110, 28).parse(output))
                 and any(Handler.final_text in line for line in Screen(110, 28).parse(output)),
                 'final reply drawn before reading mouse coordinates')
            screen = Screen(110, 28).parse(output)
            row = next(i + 1 for i, line in enumerate(screen) if '工具 · bash · 82 行' in line)
            os.write(master, f'\x1b[<0;3;{row}M\x1b[<0;3;{row}m'.encode())
            wait(lambda: '▾'.encode() in output, 'tool record expanded by click')
            for _ in range(35):
                os.write(master, b'\x1b[<65;10;5M')
                pump()
            wait(lambda: any('scroll-line-080' in line for line in Screen(110, 28).parse(output)),
                 'expanded output scrolled into view')
            requests = len(Handler.requests)
            for code in [64, 65]:
                before = len(output)
                os.write(master, f'\x1b[<{code};10;5M'.encode())
                wait(lambda: len(output) > before, 'wheel changed conversation viewport')
                assert len(Handler.requests) == requests
            os.write(master, b'sleep\r')
            wait(lambda: (root / 'started').exists(), 'long command started')
            assert Handler.requests[-1]['messages'][-1]['content'] == 'sleep', 'wheel input entered the editor'
            os.write(master, b'\x03')
            wait(lambda: any('cancelled' in (m.get('content') or '')
                             for m in json.loads(transcript.read_text())), 'cancellation saved')
            assert not (root / 'escaped').exists()
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 16, 55, 0, 0))
            os.kill(proc.pid, signal.SIGWINCH)
            time.sleep(.1)
            os.write(master, b'\x04')
            deadline = time.monotonic() + 5
            while proc.poll() is None and time.monotonic() < deadline:
                pump()
            assert proc.poll() == 0, 'TUI did not exit cleanly'
            assert termios.tcgetattr(slave) == original, 'terminal mode was not restored'
            assert b'\x1b[?1049l' in output, 'alternate screen was not restored'
            assert b'\x1b[?1000l' in output and b'\x1b[?1006l' in output, 'mouse capture was not restored'
            assert b'\x1b[<1u' in output, 'enhanced keyboard reporting was not restored'
            print('TUI PTY: live activity, Shift-Enter, Unicode, tool execution, mouse scrolling, Ctrl-C, resize and terminal restoration passed')
        finally:
            Handler.progress_release.set()
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
            os.close(master)
            os.close(slave)
            server.shutdown()
            server.server_close()


if __name__ == '__main__':
    main()
