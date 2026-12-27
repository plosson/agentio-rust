"""Loopback OAuth provider for dashboard-start.py, with a real browser redirect."""
import base64
import hashlib
import json
import re
import subprocess
import tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlencode, urlsplit

assert Path("/.dockerenv").exists()
assert not Path("/proc/net/route").read_text().splitlines()[1:]


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, body, status=200, **headers):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        for key, value in headers.items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())

    def do_GET(self):
        url = urlsplit(self.path)
        root = self.server.origin
        if url.path == "/resource":
            self.reply(dict(resource=root + "/mcp", authorization_servers=[root]))
        elif url.path == "/.well-known/oauth-authorization-server":
            self.reply(dict(issuer=root, authorization_endpoint=root + "/consent",
                            token_endpoint=root + "/token", registration_endpoint=root + "/register",
                            code_challenge_methods_supported=["S256"]))
        elif url.path == "/consent":
            params = parse_qs(url.query)
            assert params["client_id"] == ["dashboard-fixture"]
            assert params["code_challenge_method"] == ["S256"]
            assert params["resource"] == [root + "/mcp"]
            callback = params["redirect_uri"][0]
            assert re.fullmatch(r"http://localhost:\d+/callback", callback)
            result = {"state": params["state"][0]}
            if self.server.outcome == "denied":
                result["error"] = "access_denied"
            elif self.server.outcome == "approved":
                result["code"] = "local-code"
                self.server.challenge = params["code_challenge"][0]
            self.send_response(302)
            self.send_header("Location", callback + "?" + urlencode(result))
            self.end_headers()
        else:
            self.reply({}, 404)

    def do_POST(self):
        server = self.server
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/register":
            return self.reply({"client_id": "dashboard-fixture"}, 201)
        if self.path == "/token":
            params = parse_qs(raw.decode())
            assert params["code"] == ["local-code"] and server.outcome == "approved"
            digest = hashlib.sha256(params["code_verifier"][0].encode()).digest()
            assert base64.urlsafe_b64encode(digest).decode().rstrip("=") == server.challenge
            server.issued += 1
            server.token = f"synthetic-grant-{server.issued}"
            return self.reply(dict(token_type="Bearer", access_token=server.token))
        assert self.path == "/mcp"
        request = json.loads(raw)
        if self.headers.get("Authorization") != "Bearer " + server.token:
            server.rejected += 1
            return self.reply({}, 401, **{"WWW-Authenticate": f'Bearer resource_metadata="{server.origin}/resource"'})
        if request["method"] == "server/discover":
            result = dict(serverInfo={"title": "Inventory"}, supportedVersions=["2026-07-28"])
        elif request["method"] == "tools/list":
            result = dict(tools=[dict(name=name, inputSchema={"type": "object"},
                                      annotations={"readOnlyHint": name == "lookup"})
                                 for name in ("lookup", "edit")])
        else:
            assert request["method"] == "tools/call"
            server.tools.append(request["params"]["name"])
            result = dict(content=[dict(type="text", text="Stock checked")])
        self.reply(dict(jsonrpc="2.0", id=request["id"], result=result))


def exercise_renewal(browser, wait, env, creator, renewer, click, contains, visible):
    name = "Owner's team"
    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        server.origin = f"http://127.0.0.1:{server.server_port}"
        server.issued = server.rejected = 0
        server.token = "unissued"
        server.tools = []
        Thread(target=server.serve_forever, daemon=True).start()

        def consent(binary, args, outcome="approved"):
            server.outcome = outcome
            heading = {"approved": "Authorization Successful!", "denied": "Authorization Failed",
                       "missing": "Missing Authorization Code"}[outcome]
            # Keep stdin open but supply no answer. Chromium must complete the callback.
            with tempfile.NamedTemporaryFile() as log, subprocess.Popen(
                [*binary, *args, "--no-browser"], env=env, stdin=subprocess.PIPE,
                stderr=log, stdout=subprocess.PIPE
            ) as child:
                def link(_):
                    output = Path(log.name).read_text()
                    match = re.search(re.escape(server.origin) + r"/consent\?\S+", output)
                    if child.poll() is not None:
                        raise AssertionError(output)
                    return match and match.group()
                tab = browser.current_window_handle
                try:
                    url = wait.until(link)
                    browser.switch_to.new_window("tab")
                    browser.get(url)
                    assert visible("h1").text == heading
                    status = child.wait(timeout=10)
                    log.seek(0)
                    assert (status == 0) == (outcome == "approved"), log.read().decode()
                finally:
                    if child.poll() is None:
                        child.kill()
                    if browser.current_window_handle != tab:
                        browser.close()
                        browser.switch_to.window(tab)

        def tool(binary, action):
            return subprocess.run([*binary, "stock", action, "--profile", name], env=env,
                                  capture_output=True, text=True, timeout=10)

        try:
            consent(creator, ["mcp", "add", "stock", server.origin + "/mcp", "--profile", name, "--read-only"])
            assert server.issued == 1
            repair = ["profile", "reauth", "stock", name]
            vault = Path(env["AGENTIO_HOME"], "vault.enc")
            before = vault.read_bytes()
            consent(renewer, repair, "denied")
            assert server.issued == 1 and vault.read_bytes() == before
            previous = tool(renewer, "lookup")
            assert previous.returncode == 0 and "Stock checked" in previous.stdout, previous.stderr
            server.token = "revoked"
            browser.get(browser.current_url.split("#")[0] + "#profile=stock%2FOwner%27s%20team")
            browser.refresh()
            contains("#main", "Read-only.")
            check = '[data-action="test-one"][data-ref="stock/' + name + '"]'
            rejected = server.rejected
            click(check)
            contains("#main", "The last test failed")
            assert server.rejected > rejected
            command = r"agentio profile reauth stock 'Owner'\''s team'"
            contains("#main", command)
            assert visible("#main section .command button").get_attribute("data-text") == command
            before = vault.read_bytes()
            consent(renewer, repair, "missing")
            assert server.issued == 1 and vault.read_bytes() == before
            consent(renewer, repair)
            assert server.issued == 2
            click(check)
            contains("#main", "Working")
            assert "The last test failed" not in visible("#main").text
            assert "synthetic-grant-" not in browser.page_source
            for binary in (creator, renewer):
                read = tool(binary, "lookup")
                assert read.returncode == 0 and "Stock checked" in read.stdout, read.stderr
                write = tool(binary, "edit")
                assert write.returncode != 0 and "read-only" in write.stderr, write.stderr
            assert server.tools == ["lookup"] * 3
            print(renewer[0], "browser OAuth renewal, cancellation, dashboard retest and read-only checks passed")
        finally:
            server.shutdown()
