"""Linux loopback test of the checked-in examples. Pass the built CLI as argv[1]."""

import contextlib
import json
import os
from pathlib import Path
import re
import secrets
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time

EXAMPLES = Path(__file__).resolve().parents[1] / "examples"


def run(binary, parallel=False):
    server = EXAMPLES / "server.json"
    client = EXAMPLES / "client.json"
    cfg = json.loads(server.read_text())
    assert cfg["optimisation"] == "server"
    assert "quic_peer_limit" not in cfg["inbounds"][0]
    assert json.loads(client.read_text()).get("optimisation", "client") == "client"
    env = os.environ.copy()
    env.pop("TOKIO_WORKER_THREADS", None)
    with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
        work = Path(tmp)
        if parallel:
            server = work / "parallel.json"
            entry = cfg["inbounds"][0]
            entry.update(udp_sockets=4, udp_receive_thread=True, udp_parallel_intake=True)
            server.write_text(json.dumps(cfg))

        def command(*args):
            return subprocess.run(
                args,
                cwd=work,
                env=env,
                check=True,
                timeout=4,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )

        def start(*args):
            log = stack.enter_context(tempfile.TemporaryFile())
            proc = subprocess.Popen(args, cwd=work, env=env, stdout=log, stderr=log)

            def stop():
                if proc.poll() is None:
                    proc.send_signal(signal.SIGINT)
                    try:
                        proc.wait(timeout=2)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()

            stack.callback(stop)
            return proc, log

        command(
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=Example CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
        )
        command(
            "openssl",
            "req",
            "-new",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-subj",
            "/CN=localhost",
            "-keyout",
            "server.key",
            "-out",
            "leaf.csr",
        )
        (work / "leaf.ext").write_text(
            "subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n"
        )
        command(
            "openssl",
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "1",
            "-extfile",
            "leaf.ext",
            "-out",
            "server.pem",
        )

        import http.server
        import threading

        public = work / "public"
        public.mkdir()
        expected = secrets.token_bytes(16384)
        (public / "payload").write_bytes(expected)

        def handler(*args):
            return http.server.SimpleHTTPRequestHandler(*args, directory=public)

        target = stack.enter_context(http.server.HTTPServer(("127.0.0.1", 0), handler))
        thread = threading.Thread(target=target.serve_forever, args=(0.05,))
        thread.start()
        stack.callback(thread.join)
        stack.callback(target.shutdown)
        for path in (server, client):
            command(binary, "check", "-c", path)
            if parallel and path == server:
                env["TOKIO_WORKER_THREADS"] = "4"
            proc, log = start(binary, "run", "--disable-color", "-c", path)
            env.pop("TOKIO_WORKER_THREADS", None)
            for _ in range(150):
                assert proc.poll() is None, path.name
                match = re.search(rb"proxy ready.*workers=(\d+)", os.pread(log.fileno(), 65536, 0))
                if match:
                    break
                time.sleep(0.01)
            assert match, path.name
            workers = int(match[1])
            print(path.name, "workers", workers)
            if path == client:
                assert workers <= 2
            elif parallel:
                assert workers == 4
                server_proc, server_log = proc, log
                text = os.pread(log.fileno(), 65536, 0)
                assert b"parallel_readers=4" in text and b"fallback=None" in text
        command(
            "curl",
            "--noproxy",
            "",
            "-fsS",
            "--max-time",
            "3",
            "--proxy",
            "socks5h://127.0.0.1:1080",
            f"http://127.0.0.1:{target.server_port}/payload",
            "-o",
            "received",
        )
        assert (work / "received").read_bytes() == expected
        print("loopback payload verified")
        if not parallel:
            return

        def reload_expect(message):
            offset = os.fstat(server_log.fileno()).st_size
            server.write_text(json.dumps(cfg))
            server_proc.send_signal(signal.SIGHUP)
            for _ in range(150):
                assert server_proc.poll() is None
                if message in os.pread(server_log.fileno(), 65536, offset):
                    return
                time.sleep(0.01)
            raise AssertionError(message)

        # Keep a TCP stream through this exact SOCKS/QUIC session open for
        # the entire sequence, including both rejected revisions.
        sink = stack.enter_context(socket.socket())
        sink.settimeout(3)
        sink.bind(("127.0.0.1", 0))
        sink.listen()
        local = stack.enter_context(socket.create_connection(("127.0.0.1", 1080), timeout=3))
        def read_exact(sock, count):
            data = bytearray()
            while len(data) < count:
                chunk = sock.recv(count - len(data))
                assert chunk, "unexpected EOF"
                data.extend(chunk)
            return data

        local.sendall(bytes([5, 1, 0]))
        assert read_exact(local, 2) == bytes([5, 0])
        local.sendall(bytes([5, 1, 0, 1, 127, 0, 0, 1]) + struct.pack("!H", sink.getsockname()[1]))
        assert read_exact(local, 10) == bytes([5, 0, 0, 1]) + bytes(6)
        peer = stack.enter_context(sink.accept()[0])
        peer.settimeout(3)

        def exchange():
            for tx, rx in [(local, peer), (peer, local)]:
                data = secrets.token_bytes(16384)
                tx.sendall(data)
                assert read_exact(rx, len(data)) == data

        exchange()
        entry["quic_peer_limit"] = 2048
        reload_expect(b"revision=2")
        exchange()
        entry["udp_parallel_intake"] = False
        reload_expect(b"reload needs a restart")
        exchange()
        entry["udp_parallel_intake"] = None
        reload_expect(b"reload rejected")
        assert subprocess.run(
            [binary, "check", "-c", server], cwd=work, timeout=4,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        ).returncode != 0
        exchange()
        entry.update(udp_parallel_intake=True, quic_peer_limit=1)
        reload_expect(b"revision=3")
        exchange()
        local.close()
        peer.close()
        for child in (proc, server_proc):
            child.send_signal(signal.SIGTERM)
            assert child.wait(timeout=4) == 0
        with socket.socket(type=socket.SOCK_DGRAM) as rebound:
            rebound.bind(("127.0.0.1", 18443))
        print("parallel intake, active stream, SIGHUP and immediate rebinding verified")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    run(binary)
    if sys.platform == "linux":
        run(binary, parallel=True)
