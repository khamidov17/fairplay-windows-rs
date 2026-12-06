import json
import socket
import ssl
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / 'crates/fp-windows/tests/fixtures/native'


class NativeTlsFixtureTests(unittest.TestCase):
    def run_case(self, mode):
        process = subprocess.Popen([sys.executable, '-B', str(ROOT / 'tools/native-mtls-fixture.py'), mode], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.addCleanup(lambda: self.stop(process))
        port = int(process.stdout.readline())
        context = ssl.create_default_context(cafile=str(FIXTURES / 'ca.pem')) if mode != 'platform' else ssl.create_default_context()
        if mode not in {'no-client', 'platform'}:
            context.load_cert_chain(FIXTURES / 'client.pem', FIXTURES / 'key.pem')
        wire = b'GET /api/fairplay/native/session/test?nonce=abc HTTP/1.1\r\nHost: 10.200.31.64:8443\r\nCookie: private-cookie-sentinel\r\n\r\n'
        success = False
        failure = None
        with socket.create_connection(('127.0.0.1', port), timeout=3) as tcp:
            tcp.sendall(b'CONNECT 10.200.31.64:8443 HTTP/1.1\r\nHost: 10.200.31.64:8443\r\n\r\n')
            received = b''
            while not received.endswith(b'\r\n\r\n'):
                received += tcp.recv(1)
            self.assertIn(b'200 Connection Established', received)
            try:
                with context.wrap_socket(tcp, server_hostname='10.200.31.64') as tls:
                    tls.sendall(wire)
                    self.assertIn(b'200 OK', tls.recv(1024))
                    success = True
            except ssl.SSLError as error:
                failure = str(error)
        output, errors = process.communicate(timeout=10)
        self.assertEqual(process.returncode, 0, errors)
        observed = json.loads(output)
        self.assertEqual(success, mode == 'valid', failure)
        self.assertEqual(bool(observed['request']), success)
        if success:
            self.assertEqual(observed['request'], wire.decode())
            self.assertTrue(observed['peer'])

    @staticmethod
    def stop(process):
        if process.poll() is None:
            process.kill()
        process.wait(timeout=3)
        process.stdout.close()
        process.stderr.close()

    def test_valid_requires_client_certificate_and_fixed_ip_san(self):
        self.run_case('valid')

    def test_wrong_san_never_receives_http_credentials(self):
        self.run_case('wrong-host')

    def test_missing_client_identity_never_receives_http_credentials(self):
        self.run_case('no-client')

    def test_public_platform_trust_rejects_fixture_authority(self):
        self.run_case('platform')


if __name__ == '__main__':
    unittest.main()
