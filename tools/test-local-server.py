import importlib.util
from pathlib import Path
import sys
import unittest


spec = importlib.util.spec_from_file_location("local_server", Path(__file__).with_name("local-server.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
sys.addaudithook(module.loopback_only)


class LoopbackAuditTests(unittest.TestCase):
    def test_tcp_and_datagram_destinations_cannot_be_external(self):
        for event in ["socket.connect", "socket.bind", "socket.sendto", "socket.sendmsg"]:
            for address in [("203.0.113.1", 443), ("0.0.0.0", 8000), ("example.test", 443), ("::", 8000), "/tmp/socket", None]:
                with self.subTest(event=event, address=address):
                    with self.assertRaises(PermissionError):
                        sys.audit(event, object(), address)

    def test_loopback_ipv4_and_ipv6_remain_usable(self):
        for event in ["socket.connect", "socket.bind", "socket.sendto", "socket.sendmsg"]:
            for address in [("127.0.0.1", 8000), ("::1", 8000, 0, 0)]:
                sys.audit(event, object(), address)

    def test_forward_and_reverse_external_dns_are_refused(self):
        for event in ["socket.getaddrinfo", "socket.gethostbyname", "socket.gethostbyaddr"]:
            for host in ["example.test", "203.0.113.1", "2001:db8::1"]:
                with self.subTest(event=event, host=host):
                    with self.assertRaises(PermissionError):
                        sys.audit(event, host)
        with self.assertRaises(PermissionError):
            sys.audit("socket.getnameinfo", ("203.0.113.1", 8000), 0)

    def test_local_dns_queries_are_allowed(self):
        for event in ["socket.getaddrinfo", "socket.gethostbyname"]:
            for host in ["localhost", "127.0.0.1", "::1"]:
                sys.audit(event, host)
        sys.audit("socket.gethostbyaddr", "127.0.0.1")
        sys.audit("socket.getnameinfo", ("::1", 8000, 0, 0), 0)


if __name__ == "__main__":
    unittest.main()
