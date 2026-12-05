# Local real-server protocol tests

`tools/server-e2e.py` starts a copied, unmodified FairPlay FastAPI application twice: HTTP and HTTPS. The server's database, static placeholder, uploads, package directory, logs and generated test TLS material live under a unique ignored `out/server-e2e-*` directory. It copies `server/app` and `server/tools` from the explicitly supplied source path and records a SHA-256 manifest. Source repositories are never imported in place or written.

The server process receives a minimal environment with random local credentials, no production database or Redis, optional external integrations disabled, and `FAIRPLAY_APP_UPDATE_GITHUB=off`. A Python audit hook rejects non-loopback socket connections, bindings and DNS names. The driver disables proxies and redirects. HTTPS checks the generated certificate and IP subject alternative name against a fixture-specific trust root; certificate verification is never disabled.

Install the small dependency subset into this repository's ignored virtual environment, using an existing Python 3.11 or later (no downloaded Python/toolchain required):

```sh
python3.11 -m venv out/e2e-venv
out/e2e-venv/bin/python -m pip install --no-cache-dir -r tools/server-e2e-requirements.txt
./tools/cargo.sh build --profile dev -p fp-harness --bins
out/e2e-venv/bin/python tools/server-e2e.py --source ../fairplay
```

The dependency snapshot pins the versions used locally. Heavy scan/PDF/image dependencies are omitted because the copied real server starts with only the Connect feature enabled. No server source patch or replacement API is used. Connector-side signed messages are implemented independently in Python; all app-side signatures, state proof verification and Exit/update policy checks go through the compiled Rust harness.

The expanded round 2 run passed 49 assertions for HTTP and 49 for HTTPS. It covers authenticated creation, refusal of unlocked tickets, signed ticket redemption/heartbeat/state, progress and Exit refusal, signed hand-in, tamper/nonce rejection, early leave, exact sixty-second offline eligibility, reentry, actual server deadline expiry and the update contract/minimum gate. The persistent Rust `connect-driver` additionally drives confirmation, failed-save refusal, pending-record-before-release, serial replay, stale-callback refusal and blocked creation before acknowledgment against actual server replies.

The driver has important limits: monotonic elapsed time is injected for fast boundary checks; native lock acquisition is simulated; the offline pending record is persisted/reloaded by Python, not by a production Rust store. It calls the actual connector API but does not run the Node connector, an exam browser, WebView2, SSO or Windows lockdown. The larger end-to-end parity gate remains unchecked. The persistent lifecycle driver uses the actual Rust coordinator with an explicitly in-memory store. Its storage failure is injected and its lock/release acknowledgments are simulated. Neither the Python disk simulation nor the memory-store scenario substitutes for Windows DPAPI/crash tests.

Server processes are always terminated and waited for on success or failure. Evidence stays inside `out/`; it contains random test-only tokens and must not be published as production logs. The committed validation report records outcomes without copying credentials.

The final run encountered source changes adding per-exam protection. The fixture activates exams through the teacher API when mounted. If that endpoint is absent but the new database column exists, it explicitly seeds protection only in its local test database after signed connector discovery. This source-snapshot fallback is reported; it does not validate the unmounted dashboard route. See the round-2 validation record.
