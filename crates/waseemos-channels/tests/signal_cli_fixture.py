#!/usr/bin/env python3
"""Test-only `signal-cli jsonRpc` process-protocol fixture (never production code).

Speaks newline-delimited JSON-RPC over real stdin/stdout pipes, records every
spawn and every `send` request (plus attachment existence at read time) to files
under WASEEMOS_TEST_SIGNAL_FIXTURE_DIR, and supports deterministic crash / hang /
startup-failure injection controlled by `<dir>/control.json`.
"""
import json
import os
import sys


def write_json_line(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def main():
    fix_dir = os.environ["WASEEMOS_TEST_SIGNAL_FIXTURE_DIR"]
    spawns_path = os.path.join(fix_dir, "spawns.log")
    with open(spawns_path, "a", encoding="utf-8") as f:
        f.write("spawn\n")
        f.flush()
        os.fsync(f.fileno())

    with open(spawns_path, "r", encoding="utf-8") as f:
        spawn_no = len(f.readlines())

    control_path = os.path.join(fix_dir, "control.json")
    control = {}
    if os.path.exists(control_path):
        with open(control_path, "r", encoding="utf-8") as f:
            control = json.load(f)

    # Simulate a binary that crashes immediately at startup for this spawn number.
    if spawn_no >= control.get("exit_immediately_from_spawn", 10**9):
        os._exit(42)

    while True:
        line = sys.stdin.readline()
        if not line:
            break
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except Exception:
            continue
        method = req.get("method")
        req_id = req.get("id")
        if method == "listAccounts":
            write_json_line({"jsonrpc": "2.0", "id": req_id, "result": [{"number": "+15551234567"}]})
            # Optionally emit an unsolicited group envelope right after handshake.
            if "auto_emit_envelope" in control:
                write_json_line({"method": "receive", "params": {"envelope": control["auto_emit_envelope"]}})
        elif method == "listGroups":
            write_json_line({"jsonrpc": "2.0", "id": req_id, "result": []})
        elif method == "testEmitInbound":
            write_json_line({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
            write_json_line({"method": "receive", "params": {"envelope": req["params"]["envelope"]}})
        elif method == "send":
            params = req.get("params") or {}
            atts = params.get("attachments") or []
            if atts:
                checks_path = os.path.join(fix_dir, "attachment_checks.jsonl")
                with open(checks_path, "a", encoding="utf-8") as f:
                    for p in atts:
                        rec = {"path": p, "existed_during_rpc": os.path.isfile(p)}
                        f.write(json.dumps(rec) + "\n")
                    f.flush()
                    os.fsync(f.fileno())
            req_path = os.path.join(fix_dir, "send_requests.jsonl")
            with open(req_path, "a", encoding="utf-8") as f:
                f.write(json.dumps(params) + "\n")
                f.flush()
                os.fsync(f.fileno())
            write_json_line({"jsonrpc": "2.0", "id": req_id, "result": {"timestamp": 1700000000123}})
        elif method == "testCrash":
            sys.stdout.flush()
            os._exit(42)
        elif method == "testHang":
            # Deliberately never reply; next stdin line (e.g. testCrash) is still read.
            continue
        else:
            write_json_line({"jsonrpc": "2.0", "id": req_id, "result": {}})


if __name__ == "__main__":
    main()
