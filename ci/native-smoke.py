#!/usr/bin/env python3
"""Smoke test for a built synapse binary: init, serve, indexing to ready, an edit
producing a new snapshot, authenticated status, 401 without a credential, restart
and clean shutdown. Also runs find --json and an MCP tools/call against the running service. Standard library only.

Usage: native-smoke.py BINARY [STATE_DIR]
Without STATE_DIR a fresh temporary directory is used and removed afterwards.
"""

import http.client
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time

WINDOWS = os.name == "nt"


def fail(message):
    print(f"smoke failed: {message}", file=sys.stderr)
    sys.exit(1)


def cli(binary, state, *args):
    result = subprocess.run(
        [binary, "--state-dir", state, *args],
        capture_output=True,
        text=True,
        timeout=60,
    )
    if result.returncode != 0:
        fail(f"{' '.join(args)} exited {result.returncode}: {result.stderr.strip()}")
    return result.stdout


def start(binary, state):
    info = os.path.join(state, "service.json")
    if os.path.exists(info):
        os.remove(info)
    flags = subprocess.CREATE_NEW_PROCESS_GROUP if WINDOWS else 0
    process = subprocess.Popen(
        [binary, "--state-dir", state, "serve", "--port", "0"],
        stdout=subprocess.DEVNULL,
        creationflags=flags,
    )
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if process.poll() is not None:
            fail(f"serve exited early with {process.returncode}")
        try:
            with open(info, encoding="utf-8") as handle:
                return process, int(json.load(handle)["port"])
        except (OSError, ValueError, KeyError):
            time.sleep(0.05)
    process.kill()
    fail("serve did not write service.json")


def request(port, path, bearer=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    headers = {"Authorization": f"Bearer {bearer}"} if bearer else {}
    try:
        connection.request("GET", path, headers=headers)
        response = connection.getresponse()
        return response.status, response.read().decode("utf-8")
    finally:
        connection.close()


def query_smoke(binary, state, source):
    answer = json.loads(cli(binary, state, "find", "README", "--path", source, "--json"))
    keys = [item["key"] for item in answer.get("items", [])]
    if "README.md" not in keys:
        fail(f"find --json did not list README.md: {keys}")


def mcp_smoke(binary, state, source):
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "find", "arguments": {"q": "README", "path": source}},
        },
    ]
    result = subprocess.run(
        [binary, "--state-dir", state, "mcp"],
        input="".join(json.dumps(request) + "\n" for request in requests),
        capture_output=True,
        text=True,
        timeout=60,
    )
    replies = {reply["id"]: reply for reply in map(json.loads, result.stdout.splitlines()) if "id" in reply}
    call = replies.get(2)
    if call is None or call["result"]["isError"]:
        fail(f"MCP tools/call find failed: {result.stdout.strip()} {result.stderr.strip()}")
    keys = [item["key"] for item in json.loads(call["result"]["content"][0]["text"]).get("items", [])]
    if "README.md" not in keys:
        fail(f"MCP find did not list README.md: {keys}")


def handover_smoke(binary, state, source):
    saved = cli(binary, state, "save", "--title", "Smoke task", "--done", "checked the index", "--path", source, "--workspace", "smoke")
    if not saved.startswith("saved "):
        fail(f"save printed {saved.strip()!r}")
    task = saved.split()[1].rstrip(",")
    answer = json.loads(cli(binary, state, "resume", task, "--path", source, "--workspace", "smoke", "--json"))
    if answer["task"]["title"] != "Smoke task" or "changed" in answer:
        fail(f"resume did not return the saved task unchanged: {answer}")


def stop(process, state):
    if WINDOWS:
        process.send_signal(signal.CTRL_BREAK_EVENT)
    else:
        process.send_signal(signal.SIGTERM)
    try:
        code = process.wait(timeout=30)
    except subprocess.TimeoutExpired:
        process.kill()
        fail("serve did not stop within 30 seconds")
    if code != 0:
        fail(f"serve exited {code} on shutdown")
    if os.path.exists(os.path.join(state, "service.json")):
        fail("service.json remains after clean shutdown")


def wait_index(port, bearer, accept, what):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        status, body = request(port, "/api/status", bearer)
        if status == 200:
            entries = json.loads(body)["checkouts"]
            index = next((entry["index"] for entry in entries if entry["workspace"] == "smoke"), None)
            if index and accept(index):
                return index
        time.sleep(0.1)
    fail(f"index did not reach {what}")


def check_index(binary, state, source):
    process, port = start(binary, state)
    try:
        with open(os.path.join(state, "credential"), encoding="utf-8") as handle:
            bearer = handle.read().strip()
        first = wait_index(
            port,
            bearer,
            lambda index: index["state"] == "ready" and index["files"] == 1,
            "ready with 1 file",
        )
        with open(os.path.join(source, "notes.txt"), "w", encoding="utf-8") as handle:
            handle.write("edited\n")
        wait_index(
            port,
            bearer,
            lambda index: index["state"] == "ready"
            and index["files"] == 2
            and index["snapshot"] != first["snapshot"],
            "a new snapshot after an edit",
        )
    finally:
        stop(process, state)


def check_running(binary, state, source):
    process, port = start(binary, state)
    try:
        with open(os.path.join(state, "credential"), encoding="utf-8") as handle:
            bearer = handle.read().strip()
        status, _ = request(port, "/api/status")
        if status != 401:
            fail(f"status without a credential returned {status}, expected 401")
        status, body = request(port, "/api/status", bearer)
        if status != 200:
            fail(f"authenticated status returned {status}, expected 200")
        checkouts = json.loads(body)["checkouts"]
        if not any(entry["workspace"] == "smoke" for entry in checkouts):
            fail("registered checkout is missing from authenticated status")
        query_smoke(binary, state, source)
        mcp_smoke(binary, state, source)
        handover_smoke(binary, state, source)
    finally:
        stop(process, state)


def main():
    if len(sys.argv) not in (2, 3):
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    binary = os.path.abspath(sys.argv[1])
    created = len(sys.argv) == 2
    state = tempfile.mkdtemp(prefix="synapse-state-") if created else os.path.abspath(sys.argv[2])
    source = tempfile.mkdtemp(prefix="synapse-source-")
    try:
        os.makedirs(state, exist_ok=True)
        with open(os.path.join(source, "README.md"), "w", encoding="utf-8") as handle:
            handle.write("# smoke\n")
        cli(binary, state, "init", source, "--workspace", "smoke")
        check_index(binary, state, source)
        check_running(binary, state, source)
        check_running(binary, state, source)
        print("smoke ok: init, indexing and edit, serve, authenticated status, 401 without credential, find --json, MCP tools/call, save and resume, restart, clean shutdown")
    finally:
        shutil.rmtree(source, ignore_errors=True)
        if created:
            shutil.rmtree(state, ignore_errors=True)


if __name__ == "__main__":
    main()
