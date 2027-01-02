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
# Foundry and solc 0.8.39 must be installed (README.md).
#
# The tests of crates/swap-nodes and crates/ombre-exchange start real nodes: Foundry's Anvil and Ombre's programs. All
# of them listen only on 127.0.0.1, on ports from 21000 to 26999, and keep their files in target/tmp. One test needs up
# to 800 MB, and as many run at once as the memory and the cores allow. Compiling the Rust code needs up to 3 GB for a
# few seconds on a computer with 16 cores. A command that runs longer than LIMIT is stopped, and no test leaves a
# process behind.
#
# Run from the repository folder:
#   python3.15 tests/run-tests.py [--ombre-bin FOLDER]    FOLDER holds ombred and ombre-wallet-rpc
#                                                         (~/ombre/build/release/bin)
#   python3.15 tests/run-tests.py --no-wallet             leaves out everything that needs Ombre's programs
import sys

if sys.version_info < (3, 15):
    sys.exit(f"run-tests.py needs Python 3.15 or newer; this is Python {sys.version.split()[0]}.")
import argparse, os, re, shutil, signal, subprocess, threading, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIMIT = 1800   # seconds
WIDTH = 100
REAL_NODES = {"swap-nodes": "--lib", "ombre-exchange": "--bins"}   # the crates with such tests, and their other tests
NEED_OMBRE = {"checkpoints", "ombre", "swaps", "program"}   # these test files need Ombre's programs, too
PORTS = range(21000, 27000)                  # every program that a test starts listens on some of these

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

def lines_of(command: list[str], failure: list[str], folder: Path = ROOT, more: dict[str, str] = {}):
    """Yields the output of a command line by line. Puts a message into `failure` if it did not end well. `more` are
    environment variables for it."""
    # Variables such as FOUNDRY_FUZZ_RUNS would change the tests without a trace.
    environment = {name: value for name, value in os.environ.items() if not name.startswith(("FOUNDRY_", "FORGE_"))}
    environment |= {"CARGO_TERM_COLOR": "never", "CARGO_TERM_PROGRESS_WHEN": "never", "NO_COLOR": "1"} | more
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

def real_nodes(crate: Path, anvil: str, ombre_bin: Path | None) -> tuple[list[str], dict[str, str]]:
    """What `cargo test` needs for the tests with real nodes: more arguments, and environment variables. Without
    `ombre_bin`, only those that need nothing of Ombre."""
    files, more = [], {"ANVIL": anvil}
    if ombre_bin:
        more["OMBRE_BIN"] = str(ombre_bin)
    else:
        names = {file.stem for file in (crate / "tests").glob("*.rs")} - NEED_OMBRE
        files = [REAL_NODES[crate.name], *(word for name in sorted(names) for word in ("--test", name))]
    available = int(re.search(r"MemAvailable: +(\d+) kB", Path("/proc/meminfo").read_text())[1])
    at_once = max(1, min(os.process_cpu_count() or 1, available // 1_000_000, 8))
    return [*files, "--", "--include-ignored", f"--test-threads={at_once}"], more

def run_cargo(cargo: str, crate: Path, results: Results, arguments: list[str] = [], more: dict[str, str] = {}) -> None:
    """Runs the tests of one crate. Cargo names each test file before it runs it, and each one ends with a result."""
    folder = crate.relative_to(ROOT).as_posix()
    path, begin, output, failure = f"{folder} (build)", time.monotonic(), [], []
    print(start_line(path), flush=True)
    failed_before = len(results.failed)
    command = [cargo, "test", "--locked", "--offline", "--no-fail-fast", "--package", crate.name, *arguments]
    for line in lines_of(command, failure, more=more):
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

def listening() -> set[int]:
    """The ports among PORTS on which a program of this user listens."""
    ports = set()
    for line in Path("/proc/net/tcp").read_text().splitlines()[1:]:
        _, address, _, state, _, _, _, user, *_ = line.split()
        if state == "0A" and int(user) == os.getuid():   # 0A means that somebody listens there
            ports.add(int(address.split(":")[1], 16))
    return ports.intersection(PORTS)

def program(name: str, folder: str, advice: str) -> str:
    """Where a program is, even if its usual folder is not in PATH."""
    if found := shutil.which(name) or shutil.which(name, path=Path(folder).expanduser()):
        return found
    sys.exit(f"{name} not found; install {advice}")

def main() -> int:
    parser = argparse.ArgumentParser(description="Runs every test of Ombre Exchange.")
    parser.add_argument("--ombre-bin", default="~/ombre/build/release/bin",
                        help="folder with ombred and ombre-wallet-rpc")
    parser.add_argument("--no-wallet", action="store_true", help="leave out everything that needs Ombre's programs")
    options = parser.parse_args()
    ombre_bin = Path(options.ombre_bin).expanduser().resolve()
    cargo = program("cargo", "~/.cargo/bin", "Rust first (https://rustup.rs)")
    foundry = "~/.foundry/bin", "Foundry first (https://getfoundry.sh)"
    forge, anvil = program("forge", *foundry), program("anvil", *foundry)
    for name in [] if options.no_wallet else ["ombred", "ombre-wallet-rpc"]:
        if not (ombre_bin / name).is_file():
            sys.exit(f"{ombre_bin}/{name} not found; name its folder with --ombre-bin, or use --no-wallet")

    begin, results, busy = time.monotonic(), Results(), listening()
    run_forge(forge, results)   # first, because the tests with real nodes use the compiled contracts
    for manifest in sorted((ROOT / "crates").glob("*/Cargo.toml")):
        crate, real = manifest.parent, ([], {})
        if crate.name in REAL_NODES:
            real = real_nodes(crate, anvil, None if options.no_wallet else ombre_bin)
        run_cargo(cargo, crate, results, *real)
    run_python("tests/reference.py", [], results)
    if not options.no_wallet:
        run_python("tests/wallet_check.py", [str(ombre_bin)], results)

    end = time.monotonic() + 30   # a program that saves something needs a moment
    while (left := listening() - busy) and time.monotonic() < end:
        time.sleep(0.1)
    if left:
        results.failed.append(f"a program of the tests still listens on {sorted(left)}")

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
