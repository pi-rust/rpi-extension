"""No-room messaging between independent native hosts and private directories."""
import json
import shutil
import uuid


def exercise(Rpc, command, env, root, received):
    discovery = root / "local direct directory"
    private_env = dict(env, RPI_INTERCOM_DM_DIR=str(discovery))
    sessions = []

    def launch(label):
        project = root / label
        project.mkdir(exist_ok=True)
        agent = project / "agent"
        if not agent.exists():
            agent.mkdir()
            for name in ("models.json", "settings.json"):
                shutil.copyfile(root / "agent" / name, agent / name)
        rpc = Rpc(command, dict(private_env, RPI_CODING_AGENT_DIR=str(agent)), project)
        sessions.append(rpc)
        return rpc

    def slash(rpc, args):
        return rpc.call("execute_command", command="/intercom", args="dm " + args)["text"]

    def show(rpc, args):
        text = slash(rpc, args)
        assert text.startswith("{"), text
        return json.loads(text)

    try:
        left, right, third = [launch(label) for label in ("direct left", "direct right", "direct third")]
        assert not discovery.exists()
        assert "enable local messaging" in slash(third, "sessions")
        assert not discovery.exists()
        a = show(left, "on Sender")["peerId"]
        b = show(right, "on Recipient")["peerId"]
        assert [item["label"] for item in left.tool("dm_sessions")["sessions"]] == ["Recipient"]
        assert third.call("get_state")["sessionId"] not in slash(left, "sessions")
        assert "not authorized" in slash(left, f"send {b} denied")
        show(left, f"allow {b}")
        assert "has not authorized" in slash(left, f"send {b} denied")
        show(right, f"allow {a}")
        c = show(third, "on Observer")["peerId"]
        assert {entry["peerId"] for entry in show(left, "sessions")["sessions"]} == {b, c}
        assert not received.is_set()
        picker = left.call("execute_command", command="/intercom", args="dm choose")
        assert picker["kind"] == "selector"
        target, = [item for item in picker["items"] if item["label"] == "Recipient"]
        editor = left.call("execute_command", command="/intercom",
                           args=json.dumps(dict(action="select", value=target["value"])))
        assert editor["kind"] == "editor" and editor["initialText"] == f"/intercom dm send {b}\n"
        assert not show(right, "inbox")["messages"], "choosing a session sent a message"
        text = "private content between A and B"
        result = left.call("execute_command", command="/intercom",
                           args=json.dumps(dict(action="edit", text=editor["initialText"] + text)))
        response = json.loads(result["text"])
        assert response["status"] == "delivered"
        inbox = show(right, "inbox")["messages"]
        assert inbox == [{"from": a, "label": "Sender", "messageId": response["messageId"], "text": text}]
        assert not received.is_set()
        assert not show(third, "inbox")["messages"] and not show(left, "inbox")["messages"]
        assert not any(text.encode() in path.read_bytes() for path in discovery.glob("*/endpoint.json"))
        message = dict(peerId=a, messageId=str(uuid.uuid4()), text="Reply from B")
        assert right.tool("dm_send", **message)["status"] == "delivered"
        assert right.tool("dm_send", **message)["status"] == "duplicate"
        right.tool("dm_send", expect_error=True, **(message | {"text": "changed body"}))
        assert left.tool("dm_inbox")["messages"][0]["text"] == "Reply from B"
        show(right, f"revoke {a}")
        assert "has not authorized" in slash(left, f"send {b} revoked")
        show(right, "off")
        assert b not in [entry["peerId"] for entry in show(left, "sessions")["sessions"]]
        new_b = show(right, "on Recipient restarted")["peerId"]
        assert new_b != b and not show(right, "inbox")["messages"]
        assert "no longer available" in slash(left, f"send {b} old recipient")
        assert "not authorized" in slash(left, f"send {new_b} new recipient")
        right.process.kill()
        right.close(check=False)
        sessions.remove(right)
        assert [entry["peerId"] for entry in show(left, "sessions")["sessions"]] == [c]
        assert not received.is_set()
    finally:
        for rpc in sessions:
            rpc.close()
    print("PASS independent native session discovery, mutual private delivery, replay guard, revocation and crash cleanup")
