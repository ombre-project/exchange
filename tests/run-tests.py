#!/usr/bin/env python3.15
# /// script
# requires-python = ">=3.15"
# dependencies = []
# ///
# SPDX-License-Identifier: BSD-3-Clause
#
# Runs every test of Ombre Exchange, one after another. Before each one it prints a start line,
#     === HH:MM:SS <relative path> ===        (at most 100 characters)
# and after it one result line. The output of a test is shown only if the test fails. The last line gives the totals.
# Exit code: 0 when everything passed, 1 when anything did not, 130 after Ctrl+C.
#
# The tests need no network. Before the first run, `cargo fetch --locked` gets the Rust packages, and a C compiler,
# Foundry and solc 0.8.39 must be installed (README.md). No test needs much memory. Compiling the Rust code does, for a
# few seconds: up to 3 GB on a computer with 16 cores. A test that runs longer than LIMIT is stopped, and no test leaves
# a process behind.
#
# Run from the repository folder:
#   python3.15 tests/run-tests.py [--ombre-bin FOLDER]    FOLDER holds ombre-wallet-rpc (~/ombre/build/release/bin)
#   python3.15 tests/run-tests.py --no-wallet             leaves out the check with Ombre's wallet
import sys

if sys.version_info < (3, 15):
    sys.exit(f"run-tests.py needs Python 3.15 or newer; this is Python {sys.version.split()[0]}.")
import argparse, os, re, shutil, signal, subprocess, threading, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIMIT = 900   # seconds
WIDTH = 100

def start_line(path: str) -> str:
    line = f"=== {time.strftime('%H:%M:%S')} {path} ==="
    return line if len(line) <= WIDTH else line[:WIDTH - 7] + "... ==="

class Results:
    def __init__(self) -> None:
        self.passed = {"Rust tests": 0, "contract tests": 0, "Python checks": 0}
        self.failed: list[str] = []

    def add(self, path: str, kind: str, passed: int, seconds: float, output: list[str], ok: bool) -> None:
        """Prints the result line. Something that ran no test at all has failed, too."""
        ok = ok and passed > 0
        self.passed[kind] += passed
        print(f"    {'ok' if ok else 'FAILED'}, {passed} {kind.split()[1]}, {seconds:.1f} s", flush=True)
        if not ok:
            self.failed.append(path)
            print("".join(output), flush=True)

def lines_of(command: list[str], failure: list[str], folder: Path = ROOT):
    """Yields the output of a command line by line. Puts a message into `failure` if it did not end well."""
    # Variables such as FOUNDRY_FUZZ_RUNS would change the tests without a trace.
    environment = {name: value for name, value in os.environ.items() if not name.startswith(("FOUNDRY_", "FORGE_"))}
    environment |= {"CARGO_TERM_COLOR": "never", "CARGO_TERM_PROGRESS_WHEN": "never", "NO_COLOR": "1"}
    process = subprocess.Popen(command, cwd=folder, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True, errors="replace", start_new_session=True)
    def end() -> None:
        """Ends the command with everything it started. It gets 10 seconds to clean up."""
        try:
            os.killpg(process.pid, signal.SIGTERM)
            process.wait(10)
        except (ProcessLookupError, subprocess.TimeoutExpired):
            pass
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    def stop() -> None:
        failure.append(f"stopped after {LIMIT} seconds\n")
        end()
    timer = threading.Timer(LIMIT, stop)
    timer.start()
    try:
        yield from process.stdout
        if process.wait() != 0:
            failure.append(f"exit code {process.returncode}\n")
    finally:
        timer.cancel()
        end()
        process.wait()
        process.stdout.close()

def run_cargo(cargo: str, crate: Path, results: Results) -> None:
    """Runs the tests of one crate. Cargo names each test file before it runs it, and each one ends with a result."""
    folder = crate.relative_to(ROOT).as_posix()
    path, begin, output, failure = f"{folder} (build)", time.monotonic(), [], []
    print(start_line(path), flush=True)
    failed_before = len(results.failed)
    for line in lines_of([cargo, "test", "--locked", "--offline", "--no-fail-fast", "--package", crate.name], failure):
        output.append(line)
        if found := re.match(r" *(?:Running (?:unittests )?(\S+) \(|Doc-tests )", line):
            if "(build)" in path:
                print(f"    ok, {time.monotonic() - begin:.1f} s", flush=True)
            path = f"{folder}/{found[1] or 'src/lib.rs (documentation)'}"
            begin, output = time.monotonic(), []
        elif found := re.match(r"test result: (\w+)\. (\d+) passed; (\d+) failed", line):
            passed, failed = int(found[2]), int(found[3])
            if passed + failed or "src/lib.rs" not in path:   # a library without unit tests is no failure
                results.add(path, "Rust tests", passed, time.monotonic() - begin, output, found[1] == "ok")
        elif line.startswith("running ") and line.strip() != "running 0 tests":
            print(start_line(path), flush=True)
    if failure and len(results.failed) == failed_before:   # it did not build, or it crashed
        results.add(path, "Rust tests", 0, time.monotonic() - begin, output + failure, False)

def run_forge(forge: str, results: Results) -> None:
    """Compiles the contracts, then runs their test files one by one. A skipped test counts as failed.

    Osaka is the upgrade that Ethereum and Arbitrum One have now. Amsterdam, Ethereum's next one, has other gas prices.
    The million secrets test arithmetic, which stays the same, so they run only once.
    """
    folder = ROOT / "contracts"
    print(start_line("contracts (build)"), flush=True)
    begin, failure = time.monotonic(), []
    output = list(lines_of([forge, "build", "--offline"], failure, folder))
    if failure:
        results.add("contracts (build)", "contract tests", 0, time.monotonic() - begin, output + failure, False)
        return
    print(f"    ok, {time.monotonic() - begin:.1f} s", flush=True)
    for file in sorted((folder / "test").glob("*.t.sol")):
        for rules in ["osaka"] if file.name == "Million.t.sol" else ["osaka", "amsterdam"]:
            name = f"contracts/test/{file.name} ({rules})"
            print(start_line(name), flush=True)
            begin, failure = time.monotonic(), []
            command = [forge, "test", "--offline", "--hardfork", rules, "--match-path", f"test/{file.name}"]
            output = list(lines_of(command, failure, folder))
            found = re.search(r": (\d+) tests passed, (\d+) failed, (\d+) skipped", "".join(output))
            passed, *others = map(int, found.groups()) if found else (0, 1)
            results.add(name, "contract tests", passed, time.monotonic() - begin, output + failure,
                        not any(others) and not failure)

def run_python(script: str, arguments: list[str], results: Results) -> None:
    print(start_line(script), flush=True)
    begin, failure = time.monotonic(), []
    output = list(lines_of([sys.executable, script, *arguments], failure))
    found = re.fullmatch(r"PASS (\d+) checks\n", output[-1]) if output else None
    results.add(script, "Python checks", int(found[1]) if found else 0, time.monotonic() - begin, output + failure,
                found is not None and not failure)

def main() -> int:
    parser = argparse.ArgumentParser(description="Runs every test of Ombre Exchange.")
    parser.add_argument("--ombre-bin", default="~/ombre/build/release/bin", help="folder with ombre-wallet-rpc")
    parser.add_argument("--no-wallet", action="store_true", help="leave out the check with Ombre's wallet")
    options = parser.parse_args()
    ombre_bin = Path(options.ombre_bin).expanduser().resolve()
    cargo = shutil.which("cargo") or shutil.which("cargo", path=Path("~/.cargo/bin").expanduser())
    if cargo is None:
        sys.exit("cargo not found; install Rust first (https://rustup.rs)")
    forge = shutil.which("forge") or shutil.which("forge", path=Path("~/.foundry/bin").expanduser())
    if forge is None:
        sys.exit("forge not found; install Foundry first (https://getfoundry.sh)")
    if not options.no_wallet and not (ombre_bin / "ombre-wallet-rpc").is_file():
        sys.exit(f"{ombre_bin}/ombre-wallet-rpc not found; name its folder with --ombre-bin, or use --no-wallet")

    begin, results = time.monotonic(), Results()
    for manifest in sorted((ROOT / "crates").glob("*/Cargo.toml")):
        run_cargo(cargo, manifest.parent, results)
    run_forge(forge, results)
    run_python("tests/reference.py", [], results)
    if not options.no_wallet:
        run_python("tests/wallet_check.py", [str(ombre_bin)], results)

    totals = ", ".join(f"{count} {kind}" for kind, count in results.passed.items())
    if results.failed:
        print(f"FAIL: {', '.join(results.failed)}")
        return 1
    print(f"PASS: {totals} in {time.monotonic() - begin:.0f} s")
    return 0

if __name__ == "__main__":
    for number in (signal.SIGTERM, signal.SIGHUP):   # so that lines_of() can clean up
        signal.signal(number, lambda received, _: sys.exit(128 + received))
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
