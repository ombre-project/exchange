#!/usr/bin/env python3.15
# /// script
# requires-python = ">=3.15"
# dependencies = []
# ///
# SPDX-License-Identifier: BSD-3-Clause
#
# Checks the joint keys and addresses of tests/vectors.txt with Ombre's own wallet, ombre-wallet-rpc. If an address
# did not belong to its keys, the OMB of a swap would be lost, so this is not left to our own code alone.
#
# It needs Ombre's commit 3.18 (9ce153fe7) or a newer one, because older wallets take keys that do not belong to the
# address. For wallets on mainnet, testnet and stagenet, offline:
#   - signatures made with the joint spend key and the joint view key are valid for the address of the vector;
#   - a watch-only wallet, made from the address and the view key as both sides do in a swap, signs with the view key;
#   - generate_from_keys refuses a wrong view key, a wrong spend key, the address of other keys, a subaddress and an
#     address of another network. It gives the right reason, writes no file, and leaves the open wallet open;
#   - a watch-only wallet cannot notice a wrong spend key in the address. So the program must check that itself
#     (docs/protocol.md, section 4). This makes such an address with tests/reference.py;
#   - a request without the login is refused. The wallet gets the login from the environment, not its command line.
#
# The wallet files, logs and home folder are in a temporary folder that is deleted at the end. The wallets listen on
# 127.0.0.1, on a free port from 26000 to 26999. No network is needed. One wallet runs at a time and takes about
# 35 MB of memory. Making one takes 1 to 4 seconds, because it also computes 10,000 subaddresses.
#
# Run from the repository folder:
#   python3.15 tests/wallet_check.py [folder with ombre-wallet-rpc]      default: ~/ombre/build/release/bin
import sys

if sys.version_info < (3, 15):
    sys.exit(f"wallet_check.py needs Python 3.15 or newer; this is Python {sys.version.split()[0]}.")
import hashlib, http.client, json, os, re, secrets, signal, socket, subprocess, tempfile, time
from pathlib import Path
import reference

VECTORS = Path(__file__).resolve().parent / "vectors.txt"
BIN = Path(sys.argv[1] if len(sys.argv) > 1 else "~/ombre/build/release/bin").expanduser()
NETWORKS = {"mainnet": (), "testnet": ("--testnet",), "stagenet": ("--stagenet",)}
START_LIMIT = REQUEST_LIMIT = 60   # seconds
USER = "check"
WRONG_VIEW, WRONG_SPEND = (f"{key} secret key does not match main address" for key in ("view", "spend"))
WRONG_NETWORK = "Failed to parse public address"

checks = 0

def check(ok: bool, what: str) -> None:
    global checks
    if not ok:
        raise RuntimeError(what)
    checks += 1

def free_port() -> int:
    for port in range(26000, 27000):
        with socket.socket() as s:
            try:
                s.bind(("127.0.0.1", port))
                return port
            except OSError:
                pass
    raise RuntimeError("no free port from 26000 to 26999")

class Wallet:
    """One ombre-wallet-rpc process, which ends with the `with` block."""

    def __init__(self, network: str, folder: Path) -> None:
        self.network, self.folder, self.port = network, folder / network, free_port()
        self.password = secrets.token_hex(16)
        self.connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=REQUEST_LIMIT)
        self.nonce, self.count = "", 0

    def __enter__(self) -> "Wallet":
        (self.folder / "wallets").mkdir(parents=True)
        self.output = open(self.folder / "output.txt", "wb")
        self.process = subprocess.Popen(
            [BIN / "ombre-wallet-rpc", *NETWORKS[self.network], "--offline", "--wallet-dir", self.folder / "wallets",
             "--rpc-bind-ip", "127.0.0.1", "--rpc-bind-port", str(self.port),
             "--shared-ringdb-dir", self.folder / "ringdb", "--log-file", self.folder / "wallet.log"],
            stdin=subprocess.DEVNULL, stdout=self.output, stderr=subprocess.STDOUT,
            env={"HOME": str(self.folder), "PATH": os.environ["PATH"], "RPC_LOGIN": f"{USER}:{self.password}"})
        try:
            self.wait_for_start()
        except BaseException:   # a signal, too, must not leave the wallet behind
            self.__exit__()
            raise
        return self

    def wait_for_start(self) -> None:
        end = time.monotonic() + START_LIMIT
        while True:
            try:
                self.call("get_version")
                return
            except OSError as error:
                self.connection.close()
                if self.process.poll() is not None or time.monotonic() > end:
                    raise RuntimeError(f"ombre-wallet-rpc did not start on port {self.port}: {error}\n"
                                       + (self.folder / "output.txt").read_text(errors="replace")[-2000:])
                time.sleep(0.1)

    def __exit__(self, *_) -> None:
        self.process.terminate()
        try:
            self.process.wait(5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.connection.close()
        self.output.close()

    def call(self, method: str, **params) -> dict:
        """The result, or {"error": message, "code": number}."""
        body = json.dumps({"jsonrpc": "2.0", "id": "0", "method": method, "params": params}).encode()
        # Ombre's programs tie a login to one TCP connection, so the answer to the challenge must go over the
        # connection that the challenge came from. urllib opens a new one for every request, and always fails.
        for _ in range(2):
            status, headers, data = self.post(body, self.login())
            if status != 401:
                break
            self.nonce, self.count = re.search(r'algorithm=MD5,.*nonce="([^"]+)"', headers)[1], 0
        if status != 200:
            raise RuntimeError(f"{method}: HTTP status {status}")
        reply = json.loads(data)
        return reply["result"] if "result" in reply else {"error": reply["error"]["message"],
                                                          "code": reply["error"]["code"]}

    def open(self, name: str, address: str, view_key: str, spend_key: str = "") -> dict:
        return self.call("generate_from_keys", filename=name, address=address, viewkey=view_key, spendkey=spend_key,
                         password="")

    def refuses(self, what: str, reason: str, address: str, view_key: str, spend_key: str = "") -> None:
        """Checks that these keys are refused for this reason, and that nothing else happens."""
        def state() -> tuple[list[str], str]:
            files = sorted(path.name for path in (self.folder / "wallets").iterdir())
            return files, self.call("get_address")["address"]
        before = state()
        result = self.open("refused", address, view_key, spend_key)
        if "error" not in result:
            raise RuntimeError(f"{self.network}: ombre-wallet-rpc accepts {what}. This needs Ombre's commit 3.18 "
                               "(9ce153fe7) or a newer one")
        check(result == {"error": reason, "code": -1}, f"{self.network}, {what}: {result}")
        check(state() == before, f"{self.network}, {what}: the wallet has changed: {before} -> {state()}")

    def signs_for(self, address: str, kind: str) -> bool:
        """Whether the open wallet's signature with one of its keys is valid for the address."""
        signature = self.call("sign", data="Ombre Exchange", signature_type=kind)["signature"]
        result = self.call("verify", data="Ombre Exchange", address=address, signature=signature)
        return result.get("good") is True and result.get("signature_type") == kind

    def post(self, body: bytes, headers: dict[str, str]) -> tuple[int, str, bytes]:
        self.connection.request("POST", "/json_rpc", body, {"Content-Type": "application/json", **headers})
        answer = self.connection.getresponse()
        return answer.status, str(answer.headers), answer.read()

    def login(self) -> dict[str, str]:
        """The answer to the wallet's last challenge (HTTP digest login, RFC 7616), if there was one."""
        if not self.nonce:
            return {}
        def md5(*parts: str) -> str:
            return hashlib.md5(":".join(parts).encode()).hexdigest()
        self.count += 1
        count, own = f"{self.count:08x}", secrets.token_hex(8)
        secret, request = md5(USER, "ombre-rpc", self.password), md5("POST", "/json_rpc")
        response = md5(secret, self.nonce, count, own, "auth", request)
        return {"Authorization": f'Digest username="{USER}", realm="ombre-rpc", nonce="{self.nonce}", '
                                 f'uri="/json_rpc", algorithm=MD5, qop=auth, nc={count}, cnonce="{own}", '
                                 f'response="{response}"'}

def main() -> None:
    if not (BIN / "ombre-wallet-rpc").is_file():
        sys.exit(f"{BIN / 'ombre-wallet-rpc'} not found; give the folder that holds it")
    joint = [line.split() for line in VECTORS.read_text().splitlines() if line.startswith("joint ")]
    check(len(joint) == 8, "tests/vectors.txt should have 8 joint vectors")
    with tempfile.TemporaryDirectory(prefix="exchange-wallet-check-") as folder:
        for column, network in enumerate(NETWORKS, 7):
            with Wallet(network, Path(folder)) as wallet:
                vectors = joint if network == "mainnet" else joint[:2]
                for i, vector in enumerate(vectors):
                    spend_key, view_key, address = vector[5], vector[6], vector[column]
                    result = wallet.open(f"full{i}", address, view_key, spend_key)
                    check(result.get("address") == address, f"{network} joint {i}: {result}")
                    for kind in ("spend", "view"):
                        check(wallet.signs_for(address, kind), f"{network} joint {i}: the {kind} key does not fit")
                result = wallet.open("watch", address, view_key)
                check("Watch-only" in result.get("info", ""), f"{network}, watch-only: {result}")
                check(wallet.signs_for(address, "view"), f"{network}, watch-only: the view key does not fit")

                other_spend, other_view, other = joint[0][5], joint[0][6], joint[0][column]
                subaddress = wallet.call("create_address", account_index=0)["address"]
                foreign = vector[8 if column == 7 else 7]
                wallet.refuses("the address of other keys", WRONG_VIEW, other, view_key, spend_key)
                wallet.refuses("a wrong view key", WRONG_VIEW, address, other_view, spend_key)
                wallet.refuses("a wrong spend key", WRONG_SPEND, address, view_key, other_spend)
                wallet.refuses("a wrong view key to watch", WRONG_VIEW, address, other_view)
                wallet.refuses("a subaddress", WRONG_VIEW, subaddress, view_key, spend_key)
                wallet.refuses("an address of another network", WRONG_NETWORK, foreign, view_key, spend_key)

                def public(key: str) -> bytes:
                    return reference.public_key(int.from_bytes(bytes.fromhex(key), "little"))
                mixed = reference.address(network, public(other_spend), public(view_key))
                result = wallet.open("mixed", mixed, view_key)
                check(result.get("address") == mixed, f"{network}, a wrong spend key in the address: {result}")
                status, _, _ = wallet.post(b"{}", {})
                check(status == 401, f"{network}: a request without the login got status {status}")
                print(f"{network}: the wallet's signatures fit {len(vectors)} joint addresses", flush=True)

if __name__ == "__main__":
    for number in (signal.SIGTERM, signal.SIGHUP):   # so that the wallet is stopped and the folder deleted
        signal.signal(number, lambda received, _: sys.exit(128 + received))
    try:
        main()
    except RuntimeError as error:
        sys.exit(f"FAIL {error}")
    print(f"PASS {checks} checks")
