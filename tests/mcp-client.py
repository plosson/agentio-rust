"""Use an independent Streamable HTTP client against the public hub endpoint."""
import asyncio
import json
import os
import subprocess
import tempfile
from pathlib import Path

import httpx
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

assert os.path.exists("/.dockerenv")
interfaces = Path("/sys/class/net").glob("*/flags")
assert [p.parent.name for p in interfaces if int(p.read_text(), 0) & 1] == ["lo"]
phrase = "disposable SDK fixture"
profile = "private-store"
command = "private-inventory"


async def discover(base, rust):
    # This client has no admin cookie even when the owner unlocks the hub.
    async with streamable_http_client(base + "/mcp") as (read, write, session_id):
        async with ClientSession(read, write) as client:
            info = await client.initialize()
            assert info.serverInfo.name == "agentio"
            assert "install_agentio" in info.instructions
            await client.send_ping()
            listing = await client.list_tools()
            tool, = listing.tools
            assert tool.name == "install_agentio"
            assert tool.annotations.readOnlyHint and not tool.annotations.openWorldHint
            result = await client.call_tool(tool.name, {})
            assert not result.isError and session_id() is None
            content, = result.content
            assert content.type == "text"
            async with httpx.AsyncClient() as public:
                guide = await public.get(base + "/install.md")
                assert guide.status_code == 200 and guide.text == content.text
            assert "agentio login " + base in content.text
            if rust:
                assert "plosson/agentio-rust/main/scripts/install.sh" in content.text
            public_data = info.model_dump_json() + listing.model_dump_json() + content.text
            for value in (phrase, profile, "checkStock", "setStock"):
                assert value not in public_data
            # The pinned Bun registry advertises the stored service name.
            # Rust limits public discovery to static service metadata.
            entry = f"- {command} (Inventory)\n"
            if rust:
                assert command not in public_data and "Inventory" not in public_data
            else:
                assert public_data.count(command) == 1 and entry in info.instructions
            # The installer differs between projects. Compare all discovery
            # fields, including the icons, after replacing each ephemeral URL.
            normalized = json.loads(info.model_dump_json().replace(base, "<hub>"))
            normalized["instructions"] = info.instructions.replace(entry, "")
            return normalized, listing.model_dump()


async def exercise(binary, rust):
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ, HOME=home, AGENTIO_HOME=home, AGENTIO_TOKEN="",
                   AGENTIO_NO_AUTO_UPDATE="1", AGENTIO_KEEPALIVE_HOURS="0",
                   AGENTIO_PASSPHRASE=phrase, NODE_ENV="test")
        for args in (["vault", "init", "--no-migrate"],
                     ["mcp", "add", command, "http://127.0.0.1:8181/mcp", "--profile", profile]):
            subprocess.run(binary + args, check=True, env=env, timeout=15,
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        env["AGENTIO_PASSPHRASE"] = ""
        daemon = await asyncio.create_subprocess_exec(
            *binary, "daemon", "start", "--host", "127.0.0.1", "--port", "0", "--json",
            env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
        try:
            event = json.loads(await asyncio.wait_for(daemon.stdout.readline(), 15))
            assert event["event"] == "listening" and event["locked"]
            base = event["url"]
            first = await discover(base, rust)
            async with httpx.AsyncClient(base_url=base) as owner:
                for action, payload in [("unlock", {"passphrase": phrase}), ("lock", {})]:
                    response = await owner.post("/ui/api/" + action, json=payload)
                    response.raise_for_status()
                    assert (await owner.get("/health")).json()["locked"] == (action == "lock")
                    if action == "unlock":
                        assert command in (await owner.get("/ui/api/services")).json()["services"]
                    assert await discover(base, rust) == first
            return first
        finally:
            if daemon.returncode is None:
                daemon.terminate()
            await asyncio.wait_for(daemon.wait(), 10)


async def main():
    expected = await exercise(["bun", "../src/index.ts"], False)
    assert await exercise(["./target/release/agentio"], True) == expected
    print("Python MCP client verified both hubs while locked, unlocked and relocked")


asyncio.run(main())
