#!/usr/bin/env python3
"""Minimal MCP stdio client: runs a command, sends initialize + tools/list + resources/list."""
import json
import os
import queue
import subprocess
import sys
import threading
import time

cmd = sys.argv[1:]
if not cmd:
    raise SystemExit("usage: mcp_stdio_probe.py <command> [args...]")

DEFAULT_TIMEOUT = float(os.environ.get("MCP_PROBE_TIMEOUT", "120"))

p = subprocess.Popen(
    cmd,
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    text=True,
    bufsize=1,
)

stdout_queue: "queue.Queue[str | None]" = queue.Queue()


def drain_stderr():
    for line in p.stderr:
        sys.stderr.write("[stderr] " + line)


def drain_stdout():
    try:
        for line in p.stdout:
            stdout_queue.put(line)
    finally:
        stdout_queue.put(None)


threading.Thread(target=drain_stderr, daemon=True).start()
threading.Thread(target=drain_stdout, daemon=True).start()


def send(obj):
    p.stdin.write(json.dumps(obj) + "\n")
    p.stdin.flush()


def recv(expected_id, timeout=DEFAULT_TIMEOUT):
    """Return the response whose id matches; notifications and other messages are skipped."""
    deadline = time.monotonic() + timeout
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RuntimeError(f"timeout waiting for response id={expected_id}")
        try:
            line = stdout_queue.get(timeout=remaining)
        except queue.Empty as exc:
            raise RuntimeError(f"timeout waiting for response id={expected_id}") from exc
        if line is None:
            code = p.poll()
            raise RuntimeError(
                f"process exited with {code}" if code is not None else "stdout closed unexpectedly"
            )
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            sys.stderr.write("[stdout-noise] " + line + "\n")
            continue
        if msg.get("id") == expected_id:
            if "error" in msg and msg["error"] is not None:
                raise RuntimeError(
                    f"JSON-RPC error for id={expected_id}: {json.dumps(msg['error'])}"
                )
            if not isinstance(msg.get("result"), dict):
                raise RuntimeError(f"missing result object for id={expected_id}: {line}")
            return msg
        sys.stderr.write("[skipped] " + line + "\n")


def cleanup(graceful):
    try:
        if p.stdin and not p.stdin.closed:
            p.stdin.close()
    except OSError:
        pass
    if p.poll() is None:
        if graceful:
            try:
                p.wait(timeout=5)
                return
            except subprocess.TimeoutExpired:
                pass
        p.terminate()
        try:
            p.wait(timeout=5)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()


exit_code = 1
try:
    send({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "probe", "version": "0"},
        },
    })
    init = recv(1)
    print("initialize ->", json.dumps(init["result"])[:400])

    send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    send({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    tools = recv(2)
    tool_entries = tools["result"].get("tools")
    if not isinstance(tool_entries, list) or not tool_entries:
        raise RuntimeError(f"tools/list returned no tools: {json.dumps(tools['result'])}")
    names = [t["name"] for t in tool_entries]
    print("tools/list ->", names)

    send({"jsonrpc": "2.0", "id": 3, "method": "resources/list"})
    res = recv(3)
    resource_entries = res["result"].get("resources")
    if not isinstance(resource_entries, list):
        raise RuntimeError(
            f"resources/list returned invalid resources: {json.dumps(res['result'])}"
        )
    print("resources/list ->", [r["name"] for r in resource_entries])
    exit_code = 0
except Exception as exc:
    sys.stderr.write(f"probe failed: {exc}\n")
    exit_code = 1
finally:
    cleanup(graceful=(exit_code == 0))

sys.exit(exit_code)
