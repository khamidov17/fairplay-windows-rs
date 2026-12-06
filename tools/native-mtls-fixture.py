import hashlib
import json
import socket
import ssl
import sys
from pathlib import Path

fixtures = Path(__file__).resolve().parents[1] / 'crates/fp-windows/tests/fixtures/native'
mode = sys.argv[1]
if mode not in {'valid', 'wrong-host', 'no-client', 'platform'}:
    raise SystemExit('invalid fixture mode')
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.minimum_version = ssl.TLSVersion.TLSv1_2
context.maximum_version = ssl.TLSVersion.TLSv1_2
context.load_cert_chain(fixtures / ('wrong-host.pem' if mode == 'wrong-host' else 'server.pem'), fixtures / 'key.pem')
context.load_verify_locations(fixtures / 'ca.pem')
context.verify_mode = ssl.CERT_REQUIRED if mode != 'platform' else ssl.CERT_NONE
request = b''
peer = None
with socket.socket() as listener:
    listener.bind(('127.0.0.1', 0))
    listener.settimeout(8)
    listener.listen(1)
    print(listener.getsockname()[1], flush=True)
    try:
        tcp, _ = listener.accept()
        with tcp:
            tcp.settimeout(5)
            tunnel = b''
            while not tunnel.endswith(b'\r\n\r\n'):
                data = tcp.recv(1)
                if not data or len(tunnel) > 4096:
                    raise ValueError('invalid tunnel')
                tunnel += data
            if tunnel != b'CONNECT 10.200.31.64:8443 HTTP/1.1\r\nHost: 10.200.31.64:8443\r\nProxy-Connection: Keep-Alive\r\n\r\n':
                if not tunnel.startswith(b'CONNECT 10.200.31.64:8443 HTTP/1.1\r\n') or b'private-' in tunnel:
                    raise ValueError('invalid tunnel authority or leaked credentials')
            tcp.sendall(b'HTTP/1.1 200 Connection Established\r\n\r\n')
            with context.wrap_socket(tcp, server_side=True) as tls:
                der = tls.getpeercert(binary_form=True)
                peer = hashlib.sha256(der).hexdigest() if der else None
                while not request.endswith(b'\r\n\r\n'):
                    data = tls.recv(1)
                    if not data or len(request) > 32768:
                        break
                    request += data
                if request.endswith(b'\r\n\r\n'):
                    tls.sendall(b'HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}')
    except (OSError, ValueError):
        pass
print(json.dumps({'request': request.decode('ascii', errors='replace'), 'peer': peer}), flush=True)
