import json
import socket
import ssl
from pathlib import Path

fixtures = Path(__file__).resolve().parents[1] / 'crates/fp-windows/tests/fixtures/native'
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.minimum_version = ssl.TLSVersion.TLSv1_2
context.maximum_version = ssl.TLSVersion.TLSv1_2
context.load_cert_chain(fixtures / 'server.pem', fixtures / 'key.pem')
request = b''
tunnel = b''
with socket.socket() as listener:
    listener.bind(('127.0.0.1', 0))
    listener.listen(1)
    listener.settimeout(8)
    print(listener.getsockname()[1], flush=True)
    try:
        tcp, _ = listener.accept()
        with tcp:
            tcp.settimeout(5)
            while not tunnel.endswith(b'\r\n\r\n'):
                data = tcp.recv(1)
                if not data or len(tunnel) > 4096:
                    raise ValueError('invalid tunnel')
                tunnel += data
            if not tunnel.startswith(b'CONNECT api.github.com:443 HTTP/1.1\r\n'):
                raise ValueError('invalid authority')
            tcp.sendall(b'HTTP/1.1 200 Connection Established\r\n\r\n')
            with context.wrap_socket(tcp, server_side=True) as tls:
                while not request.endswith(b'\r\n\r\n'):
                    data = tls.recv(1)
                    if not data or len(request) > 32768:
                        break
                    request += data
    except (OSError, ValueError):
        pass
print(json.dumps({'request': request.decode('ascii', errors='replace'), 'tunnel': tunnel.decode('ascii', errors='replace')}), flush=True)
