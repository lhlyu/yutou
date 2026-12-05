"""Offline PTY checks for batched input, queue cancellation, task boundaries and errors."""
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time

from terminal_screen import Screen


class Handler(BaseHTTPRequestHandler):
    requests = []
    gates = {name: threading.Event() for name in ['first', 'first-final', 'second\nline\n\nthird-edited', 'error']}

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.requests.append(body)
        last = body['messages'][-1]
        task = next(m['content'] for m in reversed(body['messages']) if m['role'] == 'user')
        gate = 'first-final' if last['role'] == 'tool' and task == 'first' else task
        if gate in self.gates and not self.gates[gate].wait(timeout=15):
            return
        status = 200
        if task == 'error':
            status = 422
            reply = {'error': {'type': 'invalid_request_error', 'message': 'queue-test-error'}}
        else:
            message = {'role': 'assistant', 'content': f'done:{task}'}
            if last['role'] == 'user' and task in ['first', 'sleep', 'exit-block']:
                command = 'printf tool-ok'
                if task != 'first':
                    command = f'printf started > {task}-started; sleep 30; printf escaped > {task}-escaped'
                message['tool_calls'] = [{'id': f'call-{len(self.requests)}', 'type': 'function',
                                          'function': {'name': 'bash', 'arguments': json.dumps({'command': command})}}]
            reply = {'choices': [{'message': message,
                                  'finish_reason': 'tool_calls' if message.get('tool_calls') else 'stop'}]}
        data = json.dumps(reply).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    binary = Path(__file__).resolve().parents[1] / 'target/debug/yutou'
    with tempfile.TemporaryDirectory(prefix='yutou-queue-') as folder:
        root = Path(folder)
        (root / 'candidate.rs').write_text('completion fixture')
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 28, 110, 0, 0))
        env = {key: value for key, value in os.environ.items() if not key.startswith('YUTOU_')}
        env.update(TERM='xterm-256color', YUTOU_HOME=str(root / 'home'), YUTOU_MODEL='fake',
                   YUTOU_API='chat', YUTOU_BASE_URL=f'http://127.0.0.1:{server.server_port}/v1',
                   YUTOU_API_KEY_ENV='YUTOU_QUEUE_TEST_KEY', YUTOU_QUEUE_TEST_KEY='offline')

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

        def screen():
            return '\n'.join(Screen(110, 28).parse(output))

        def wait(predicate, description):
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                pump()
                if predicate():
                    return
                if proc.poll() is not None:
                    assert predicate(), output.decode(errors='replace')[-2000:]
                    return
            raise AssertionError(f'Timed out: {description}\n{screen()}')

        def transcript():
            return json.loads(next((root / 'home/sessions').glob('*/transcript.json')).read_text())

        def wait_idle(content):
            wait(lambda: transcript()[-1].get('content') == content and 'Esc 停止' not in screen(), content)

        def assert_still_queued(count):
            until = time.monotonic() + .2
            while time.monotonic() < until:
                pump()
            assert len(Handler.requests) == count, (count, [r['messages'][-1] for r in Handler.requests])

        try:
            wait(lambda: 'Ready' in screen(), 'initial draw')
            os.write(master, b'first\r')
            wait(lambda: len(Handler.requests) == 1, 'first request blocked')
            os.write(master, b'second\x1b\rline\rcancel-me\rthird\r')
            wait(lambda: '待发送 3 条' in screen(), 'three queued inputs')
            os.write(master, b'\x1b[1;5B\x1b[3;5~')
            wait(lambda: '待发送 2 条' in screen() and 'cancel-me' not in screen(), 'selected middle input cancelled')
            os.write(master, b'\x1b[3;5:2~')
            assert_still_queued(1)
            assert '待发送 2 条' in screen(), 'held cancellation key removed another message'
            assert [m['content'] for m in transcript() if m['role'] == 'user'] == ['first']
            os.write(master, b'/new\r')
            wait(lambda: '/new' in screen(), 'busy slash command retained as input')
            assert len(list((root / 'home/sessions').iterdir())) == 1
            os.write(master, b'\x15\x1b[1;3A')
            wait(lambda: '待发送 1 条' in screen() and 'third' in screen(), 'retrieve latest queued input')
            os.write(master, b'-edited\rdraft-stays')
            wait(lambda: '待发送 2 条' in screen() and 'draft-stays' in screen(), 'edited input queued with new draft')
            Handler.gates['first'].set()
            wait(lambda: len(Handler.requests) == 2, 'tool result sent before queued input')
            assert Handler.requests[1]['messages'][-1]['role'] == 'tool'
            assert_still_queued(2)
            assert 'draft-stays' in screen()
            Handler.gates['first-final'].set()
            wait(lambda: len(Handler.requests) == 3, 'all queued inputs submitted in one request')
            batch = 'second\nline\n\nthird-edited'
            assert Handler.requests[2]['messages'][-1]['content'] == batch
            assert [m['content'] for m in transcript() if m['role'] == 'user'] == ['first', batch]
            assert 'cancel-me' not in json.dumps(Handler.requests), 'cancelled input reached the model'
            os.write(master, b'\x15next-batch\rmouse-cancel\rdraft-stays')
            wait(lambda: '待发送 2 条' in screen(), 'new inputs stay in the next batch')
            os.write(master, b'\x15@candidate')
            wait(lambda: '@ 文件' in screen() and 'candidate.rs' in screen()
                 and 'mouse-cancel' in screen() and 'next-batch' in screen(),
                 'file candidates do not cover the queue')
            row = next(index + 1 for index, line in enumerate(Screen(110, 28).parse(output))
                       if 'mouse-cancel' in line)
            os.write(master, f'\x1b[<0;109;{row}M\x1b[<0;109;{row}m'.encode())
            wait(lambda: '待发送 1 条' in screen() and 'mouse-cancel' not in screen(), 'mouse cancellation beside file completion')
            assert '@candidate' in screen(), 'mouse cancellation changed the input draft'
            os.write(master, b'\x15draft-stays')
            wait(lambda: 'draft-stays' in screen() and '@ 文件' not in screen(), 'draft restored after file search')
            assert_still_queued(3)
            Handler.gates[batch].set()
            wait_idle('done:next-batch')
            assert len(Handler.requests) == 4
            assert Handler.requests[3]['messages'][-1]['content'] == 'next-batch'
            assert 'draft-stays' in screen(), 'automatic dispatch erased the unsent draft'

            os.write(master, b'\x15sleep\r')
            wait(lambda: (root / 'sleep-started').exists(), 'cancellable tool started')
            os.write(master, b'after-stop\rcancel-paused\rafter-stop-2\r')
            wait(lambda: '待发送 3 条' in screen(), 'inputs queued during tool execution')
            os.write(master, b'\x03')
            wait(lambda: '队列已暂停' in screen() and 'Esc 停止' not in screen(), 'cancellation pauses queue')
            os.write(master, b'\x1b[13;1:2u')
            assert_still_queued(5)
            assert '队列已暂停' in screen(), 'held Enter resumed a paused queue'
            os.write(master, b'\x1b[1;5B\x1b[3;5~')
            wait(lambda: '待发送 2 条' in screen() and 'cancel-paused' not in screen(), 'cancelling input while paused')
            assert_still_queued(5)
            assert not (root / 'sleep-escaped').exists()
            os.write(master, b'\r')
            wait_idle('done:after-stop\n\nafter-stop-2')
            assert len(Handler.requests) == 6
            assert Handler.requests[-1]['messages'][-1]['content'] == 'after-stop\n\nafter-stop-2'
            assert 'cancel-paused' not in json.dumps(Handler.requests)

            os.write(master, b'error\r')
            wait(lambda: len(Handler.requests) == 7, 'error request blocked')
            os.write(master, b'after-error\r')
            wait(lambda: '待发送 1 条' in screen(), 'input queued before error')
            Handler.gates['error'].set()
            wait(lambda: 'queue-test-error' in screen() and '队列已暂停' in screen(), 'API error pauses queue')
            assert_still_queued(7)
            os.write(master, b'\r')
            wait_idle('done:after-error')
            assert len(Handler.requests) == 8

            os.write(master, b'exit-block\r')
            wait(lambda: (root / 'exit-block-started').exists(), 'tool started before exit')
            os.write(master, b'never-run\r')
            wait(lambda: '待发送 1 条' in screen(), 'pending input before exit')
            os.write(master, b'/exit\r')
            wait(lambda: proc.poll() is not None, '/exit stops the running task with pending input')
            assert proc.returncode == 0
            assert len(Handler.requests) == 9, 'exit started a queued task'
            assert not (root / 'exit-block-escaped').exists()
            assert b'\x1b[?1049l' in output, 'alternate screen was not restored'
            assert b'\x1b[?1000l' in output, 'mouse capture was not restored'
            assert 'mouse-cancel' not in json.dumps(Handler.requests)
            print('TUI queue PTY: batched input, keyboard and mouse cancellation, file completion, repeat keys, draft preservation, task boundaries, errors, resume and /exit passed')
        finally:
            for gate in Handler.gates.values():
                gate.set()
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
            os.close(master)
            os.close(slave)
            server.shutdown()
            server.server_close()


if __name__ == '__main__':
    main()
