"""分别检查 EOF 退出、空闲时宿主退出、写像素时宿主退出。祖辈进程故意持有管道两端。"""
from pathlib import Path
from select import select
from struct import pack, unpack
from subprocess import Popen, PIPE
from time import monotonic
import json
import sys

PROTOCOL = 2
LAUNCHER = """
import os, signal, subprocess, sys
worker = subprocess.Popen([sys.argv[1], str(os.getpid())])
print(worker.pid, file=sys.stderr, flush=True)
signal.pause()
"""


def receive(channel, count, timeout=6):
    """只读一个确定长度的响应，用期限防止把孤儿进程误认为成功。"""
    data = bytearray()
    end = monotonic() + timeout
    while len(data) < count:
        assert select([channel], [], [], max(0, end - monotonic()))[0], 'worker response timed out'
        part = channel.read(count - len(data))
        assert part, 'worker disconnected'
        data.extend(part)
    return data


def exchange(parent, number, request, data=b''):
    """发送同版本的二进制帧，确认一次应答再继续测试。"""
    payload = json.dumps([PROTOCOL, number, request]).encode()
    chunk = memoryview(pack('<I', len(payload)) + payload + data)
    while chunk:
        chunk = chunk[parent.stdin.write(chunk):]
    count, = unpack('<I', receive(parent.stdout, 4))
    assert count < 1024
    version, seq, reply = json.loads(receive(parent.stdout, count))
    assert (version, seq) == (PROTOCOL, number)
    return reply


def wait_exit(channel):
    """从独立 stderr 检查进程退出，避免为观察而排空被测的像素管道。"""
    assert select([channel], [], [], 3)[0], 'PDF worker still alive after parent exit'
    assert channel.read(1) == b''


def check(worker, stage):
    """宿主结束前先确认工作进程已经接收真实文档，必要时使像素输出阻塞。"""
    data = Path('output/oracle/inputs/matrix-pdf.pdf').read_bytes()
    command = [sys.executable, '-IB', '-c', LAUNCHER, worker]
    with Popen(command, stdin=PIPE, stdout=PIPE, stderr=PIPE, bufsize=0) as parent:
        try:
            pid = int(parent.stderr.readline())
            assert exchange(parent, 1, {'Open': len(data)}, data) == {'Opened': 2}
            if stage == 'pixels':
                opts = dict(dpi=200, max_width_or_height=3500, auto_upscale=False, max_upscale_dpi=None)
                image = dict(index=0, options=opts, kind='pil_img', crops=None)
                header = exchange(parent, 2, {'Page': image})['Pixels']
                assert header['width'] * header['height'] * 3 > 2**20
                assert select([parent.stdout], [], [], 2)[0]
            assert parent.poll() is None
            start = monotonic()
            parent.kill()
            parent.wait(3)
            wait_exit(parent.stderr)
            print(stage, 'parent', parent.pid, 'worker', pid, 'released in', round(monotonic()-start, 4))
        finally:
            if parent.poll() is None:
                parent.kill()
                parent.wait(3)
            # 无监视能力的旧版本仍可断开管道清理。
            parent.stdin.close()
            parent.stdout.close()
            assert select([parent.stderr], [], [], 4)[0]


def main():
    """无宿主参数的手工启动应在正常 EOF 时返回成功。"""
    worker = Path(sys.argv[1]).resolve(strict=True)
    with Popen([worker], stdin=PIPE, stdout=PIPE, bufsize=0) as process:
        assert exchange(process, 1, 'Close') == 'Released'
        process.stdin.close()
        assert process.wait(3) == 0
    # 工作进程不能把旧版帧当作同版请求执行，否则裁图错误会丢失类型和来源。
    with Popen([worker], stdin=PIPE, stdout=PIPE, stderr=PIPE) as process:
        payload = json.dumps([1, 1, 'Close']).encode()
        reply, error = process.communicate(pack('<I', len(payload)) + payload, timeout=3)
        assert process.returncode != 0 and not reply and b'protocol version mismatch' in error
    for stage in sys.argv[2:] or ['idle', 'pixels']:
        check(worker, stage)


if __name__ == '__main__':
    main()
