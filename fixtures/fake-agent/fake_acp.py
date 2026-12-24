#!/usr/bin/env python3
"""Fake ACP agent for engine tests: speaks the Agent Client Protocol over
stdio and plays one scripted scenario. It never contacts a network or model.

Usage: fake_acp.py SCENARIO [--log FILE]
  --log FILE  every JSON message received is appended to FILE, one per line.

Scenarios: silent (never answers initialize), ignorecancel, permafter, badversion, crashlater (text, then exit after the first prompt), text, tools, permission, cancel, crash, refuse, authreq, load,
           noise, fsprobe, maxtokens, byprompt ([cancel] or [refuse] in the message)
"""
import json
import sys
import time

scenario = sys.argv[1] if len(sys.argv) > 1 else "text"
log_path = sys.argv[sys.argv.index("--log") + 1] if "--log" in sys.argv else None


def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def update(session, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": session, "update": body}})


def chunk(session, text):
    update(session, {"sessionUpdate": "agent_message_chunk",
                     "content": {"type": "text", "text": text}})


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    msg = json.loads(line)
    if log_path:
        with open(log_path, "a") as f:
            f.write(json.dumps(msg) + "\n")
    return msg


def wait_response(rpc_id):
    """Read until the response to our request `rpc_id` arrives."""
    while True:
        msg = read()
        if msg.get("id") == rpc_id and "method" not in msg:
            return msg


SESSION = "fake-session-1"
can_load = scenario == "load"

while True:
    msg = read()
    method = msg.get("method")
    rid = msg.get("id")
    if method == "initialize" and scenario == "silent":
        while True:
            time.sleep(60)
    if method == "initialize":
        if scenario == "noise":
            sys.stdout.write("starting up, not json\n")
            sys.stdout.flush()
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": 99 if scenario == "badversion" else 1,
            "agentCapabilities": {"loadSession": can_load},
            "authMethods": []}})
    elif method == "session/new":
        if scenario == "authreq":
            send({"jsonrpc": "2.0", "id": rid, "error": {
                "code": -32000, "message": "Sign in with the agent's own CLI first."}})
        else:
            send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": SESSION}})
    elif method == "session/load":
        sid = msg["params"]["sessionId"]
        if sid == "known-session":
            update(sid, {"sessionUpdate": "agent_message_chunk",
                         "content": {"type": "text", "text": "OLD HISTORY"}})
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
        else:
            send({"jsonrpc": "2.0", "id": rid, "error": {
                "code": -32002, "message": "Session not found"}})
    elif method == "session/prompt":
        sid = msg["params"]["sessionId"]
        turn = scenario
        if scenario == "byprompt":
            # the message says how this turn goes
            said = msg["params"]["prompt"][0]["text"]
            turn = ("cancel" if "[cancel]" in said
                    else "refuse" if "[refuse]" in said else "text")
        if turn in ("text", "load", "noise", "crashlater"):
            chunk(sid, "Hel")
            chunk(sid, "lo")
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            if scenario == "crashlater":
                sys.exit(0)
        elif turn == "tools":
            update(sid, {"sessionUpdate": "agent_thought_chunk",
                         "content": {"type": "text", "text": "thinking"}})
            chunk(sid, "Let me look. ")
            update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t1",
                         "title": "Read model.py", "kind": "read", "status": "pending"})
            update(sid, {"sessionUpdate": "tool_call_update", "toolCallId": "t1",
                         "status": "in_progress"})
            update(sid, {"sessionUpdate": "tool_call_update", "toolCallId": "t1",
                         "status": "completed",
                         "content": [{"type": "content",
                                      "content": {"type": "text", "text": "file body"}}]})
            update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t2",
                         "title": "Run build", "kind": "execute", "status": "pending"})
            update(sid, {"sessionUpdate": "tool_call_update", "toolCallId": "t2",
                         "status": "failed", "rawOutput": "exit 1"})
            chunk(sid, "Done.")
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        elif turn == "permission":
            update(sid, {"sessionUpdate": "tool_call", "toolCallId": "p1",
                         "title": "Run rm -rf build", "kind": "execute", "status": "pending"})
            send({"jsonrpc": "2.0", "id": 100, "method": "session/request_permission",
                  "params": {"sessionId": sid,
                             "toolCall": {"toolCallId": "p1", "title": "Run rm -rf build",
                                          "rawInput": {"command": "rm -rf build"}},
                             "options": [
                                 {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"},
                                 {"optionId": "reject-once", "name": "Reject", "kind": "reject_once"}]}})
            reply = wait_response(100)
            outcome = reply["result"]["outcome"]
            chosen = outcome.get("optionId", outcome["outcome"])
            chunk(sid, "permission: " + chosen)
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        elif turn == "cancel":
            chunk(sid, "working")
            # waits for the client's cancel, then reports it
            while True:
                m = read()
                if m.get("method") == "session/cancel":
                    break
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "cancelled"}})
        elif turn == "ignorecancel":
            chunk(sid, "working")
            # never answers and never looks at the client again
            while True:
                time.sleep(60)
        elif turn == "permafter":
            chunk(sid, "working")
            while True:
                m = read()
                if m.get("method") == "session/cancel":
                    break
            # asks anyway, after the cancel
            send({"jsonrpc": "2.0", "id": 100, "method": "session/request_permission",
                  "params": {"sessionId": sid, "toolCall": {"toolCallId": "p1", "title": "Late"},
                             "options": [{"optionId": "allow-once", "name": "Allow once",
                                          "kind": "allow_once"}]}})
            wait_response(100)
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "cancelled"}})
        elif turn == "cancelperm":
            send({"jsonrpc": "2.0", "id": 100, "method": "session/request_permission",
                  "params": {"sessionId": sid, "toolCall": {"toolCallId": "p1", "title": "Run it"},
                             "options": [{"optionId": "allow-once", "name": "Allow once",
                                          "kind": "allow_once"}]}})
            got_cancel = False
            got_reply = False
            while not (got_cancel and got_reply):
                m = read()
                if m.get("method") == "session/cancel":
                    got_cancel = True
                elif m.get("id") == 100:
                    got_reply = True
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "cancelled"}})
        elif turn == "crash":
            chunk(sid, "partial")
            sys.stderr.write("boom: out of memory\n")
            sys.stderr.flush()
            sys.exit(3)
        elif turn == "refuse":
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "refusal"}})
        elif turn == "maxtokens":
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "max_tokens"}})
        elif turn == "fsprobe":
            send({"jsonrpc": "2.0", "id": 200, "method": "fs/read_text_file",
                  "params": {"sessionId": sid, "path": "/x"}})
            reply = wait_response(200)
            chunk(sid, "fs: " + ("error" if "error" in reply else "ok"))
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
