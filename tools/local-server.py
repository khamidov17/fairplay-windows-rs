import ipaddress
import os
from pathlib import Path
import sys


def require_loopback(address):
    if not isinstance(address, tuple) or not address:
        raise PermissionError("local fixture permits loopback sockets only")
    try:
        allowed = ipaddress.ip_address(address[0]).is_loopback
    except ValueError:
        allowed = False
    if not allowed:
        raise PermissionError("local fixture permits loopback sockets only")


def loopback_only(event, args):
    if event in {"socket.connect", "socket.bind", "socket.sendto", "socket.sendmsg"}:
        require_loopback(args[1])
    elif event in {"socket.getaddrinfo", "socket.gethostbyname"}:
        if args[0] not in {"127.0.0.1", "::1", "localhost", None}:
            raise PermissionError("local fixture refuses external DNS")
    elif event == "socket.gethostbyaddr":
        require_loopback((args[0], 0))
    elif event == "socket.getnameinfo":
        require_loopback(args[0])


def main():
    sys.addaudithook(loopback_only)
    sys.path.insert(0, str(Path.cwd()))
    import uvicorn

    uvicorn.run(
        "app.main:app",
        host="127.0.0.1",
        port=int(os.environ["FP_TEST_PORT"]),
        access_log=False,
        loop="asyncio",
        ssl_keyfile=os.environ.get("FP_TEST_TLS_KEY"),
        ssl_certfile=os.environ.get("FP_TEST_TLS_CERT"),
    )


if __name__ == "__main__":
    main()
