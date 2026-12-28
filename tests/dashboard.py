"""Exercise the standalone Rust daemon using a disposable Chromium profile."""
import fcntl
import json
import os
import re
import socket
import sqlite3
import subprocess
import time
import tempfile
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Thread
from urllib.parse import urlsplit
from pathlib import Path
from selenium import webdriver
from selenium.common.exceptions import StaleElementReferenceException
from selenium.webdriver.chrome.service import Service
from selenium.webdriver.common.by import By
from selenium.webdriver.support.ui import Select, WebDriverWait
from selenium.webdriver.support import expected_conditions as EC

assert Path("/.dockerenv").exists()
home = tempfile.mkdtemp()
password = "synthetic dashboard fixture"
cli = "/usr/local/bin/agentio"
env = dict(os.environ, HOME=home, AGENTIO_HOME=home + "/vault", AGENTIO_KEEPALIVE_HOURS="0",
           AGENTIO_PASSPHRASE=password, AGENTIO_NO_AUTO_UPDATE="1")
for command in (["vault", "init", "--no-migrate"], ["profile", "add", "secrets", "--profile", "demo",
                  "--description", "\ufeff  Shared inbox \ufeff"],
                ["secrets", "set", "PRIVATE_NAME", "PRIVATE_VALUE"],
                ["secrets", "profile", "add", "--profile", "departing"]):
    subprocess.run([cli, *command], env=env, check=True, stdout=subprocess.DEVNULL)
# Seed historical reads for removed machines, plus a failed and an expired use.
now = int(time.time() * 1000)
with sqlite3.connect(home + "/vault/usage.db") as db:
    for i in range(7):
        db.execute("INSERT INTO events VALUES(?,?,?,?,?,?,?,?,?,?)",
                   (now - (31 if i == 6 else i) * 86400000, "notes", "old" + str(i),
                    "notes list", "client", "key" + str(i), "Retired " + str(i),
                    "error" if i == 2 else "ok", None, "1.0.0"))
db.close()
env.pop("AGENTIO_PASSPHRASE")
daemon = subprocess.Popen([cli, "daemon", "start", "--host", "127.0.0.1", "--port", "0", "--json"],
                          env=env, stdout=subprocess.PIPE, text=True)
login = None
browser = None
pager = None
mcp = None
pages = []


class Pager(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass  # The request path contains the private pager token.

    def do_POST(self):
        assert self.path == "/p/FixturePhone0001"
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if raw == b"{":
            self.send_error(400)
            return
        pages.append(json.loads(raw))
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"id":"test","view_url":"https://example.test/one"}')



class Catalog(BaseHTTPRequestHandler):
    changed = False

    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if request["method"] == "server/discover":
            result = {"serverInfo": {"title": "Warehouse"}, "supportedVersions": ["2026-03-01"]}
        elif request["method"] == "tools/list":
            result = {"tools": [
                {"name": "lookup", "annotations": {"readOnlyHint": True}},
                {"name": "editItem", "annotations": {"readOnlyHint": self.changed}},
            ]}
        else:
            self.send_error(400)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode())


try:
    hub = json.loads(daemon.stdout.readline())
    assert hub["locked"]
    options = webdriver.ChromeOptions()
    for arg in ("--headless", "--no-sandbox", "--disable-dev-shm-usage", "--disable-background-networking",
                "--window-size=1440,960", "--force-prefers-reduced-motion", "--user-data-dir=" + home + "/browser"):
        options.add_argument(arg)
    options.set_capability("goog:loggingPrefs", {"browser": "ALL"})
    browser = webdriver.Chrome(service=Service("/usr/bin/chromedriver"), options=options)
    wait = WebDriverWait(browser, 12, ignored_exceptions=(StaleElementReferenceException,))
    def visible(css):
        return wait.until(EC.visibility_of_element_located((By.CSS_SELECTOR, css)))
    def click(css):
        # Navigation and background refresh can replace a control between
        # Selenium locating it and dispatching the click. Resolve it again.
        clickable = EC.element_to_be_clickable((By.CSS_SELECTOR, css))
        def dispatch(driver):
            element = clickable(driver)
            if not element:
                return False
            element.click()
            return True
        wait.until(dispatch)
    # Wait for background navigation requests before the next browser action.
    browser.execute_cdp_cmd("Page.addScriptToEvaluateOnNewDocument", {"source": """
        window.activeCalls = 0;
        window.machineWrites = 0;
        window.usageReads = 0;
        const fetchNative = window.fetch;
        window.fetch = (...args) => {
            window.activeCalls++;
            if (args[0] === '/ui/api/usage') window.usageReads++;
            if (args[1]?.method === 'PATCH' && String(args[0]).startsWith('/ui/api/keys/')) window.machineWrites++;
            return fetchNative(...args).finally(() => window.activeCalls--);
        };
    """})
    browser.get(hub["url"] + "/")
    assert browser.current_url.startswith(hub["url"] + "/ui")
    visible("#passphrase").send_keys(password)
    click("#unlock-btn")
    assert hub["url"] + "/install.md" in visible(".connect-panel .prompt").text
    click('[data-action="connect-tab"][data-tab="hand"]')
    panel = visible(".connect-panel").text
    assert "plosson/agentio-rust/main/scripts/install.sh" in panel and "agentio login " + hub["url"] in panel
    click('[data-action="connect-tab"][data-tab="mcp"]')
    assert hub["url"] + "/mcp" in visible(".connect-panel").text
    click('[data-tab="profiles"]')
    click('#list a[href="#profile=secrets%2Fdemo"]')
    click('[data-action="test-one"]')
    wait.until(lambda b: "Working" in visible("#main").text)
    assert "1 secret" in visible("#main").text
    assert "PRIVATE_" not in browser.page_source
    def hold_refresh(path="/ui/api/status?test=false", trigger=None):
        # Delay one real response until a newer action has completed.
        browser.execute_script("""
            const request = window.fetch, path = arguments[0];
            window.fetch = async (...args) => {
                const response = await request(...args);
                if (args[0] === path) {
                    window.fetch = request;
                    await new Promise(resolve => { window.finishRefresh = resolve; });
                }
                return response;
            };
        """, path)
        if trigger:
            click(trigger)
        else:
            browser.execute_script("document.dispatchEvent(new Event('visibilitychange'))")
        wait.until(lambda b: b.execute_script("return typeof window.finishRefresh === 'function' && window.activeCalls === 0"))

    def release_refresh():
        browser.execute_async_script("""
            const done = arguments[0];
            window.finishRefresh();
            delete window.finishRefresh;
            requestAnimationFrame(() => requestAnimationFrame(() => done(true)));
        """)

    def hold_mutation(selector, method="PATCH"):
        # The daemon has committed the change. Delay only the browser's
        # receipt of the response while the owner starts another edit.
        browser.execute_script("""
            const request = window.fetch, method = arguments[0];
            window.fetch = async (...args) => {
                const response = await request(...args);
                if (args[1]?.method === method) {
                    window.fetch = request;
                    await new Promise(resolve => { window.finishRefresh = resolve; });
                }
                return response;
            };
        """, method)
        click(selector)
        wait.until(lambda b: b.execute_script("return typeof window.finishRefresh === 'function'"))

    def hold_save(submit):
        hold_mutation(f'form[data-submit="{submit}"] button')

    def finish_save(message, selector, draft):
        field = visible(selector)
        field.clear()
        field.send_keys(draft)
        release_refresh()
        wait.until(EC.text_to_be_present_in_element((By.ID, "toasts"), message))
        assert browser.execute_script("return document.querySelector(arguments[0])?.value", selector) == draft, \
            "Late save discarded the current draft"
        click('[data-action="cancel-rename"]')

    # The DELETE response has arrived, but the follow-up profile list is
    # still in flight. Its completion belongs to the old owner session.
    click('#list a[href="#profile=secrets%2Fdeparting"]')
    click('[data-action="delete-profile"][data-ref="secrets/departing"]')
    hold_refresh(trigger="#confirm-ok")
    click('#list a[href="#profile=secrets%2Fdemo"]')
    visible('[data-action="test-one"][data-ref="secrets/demo"]')
    click('.sign-out')
    visible("#passphrase")
    release_refresh()
    assert "Sign in to continue" in visible("#main").text
    assert browser.current_url.endswith("#profile=secrets%2Fdemo")
    assert not browser.execute_script("return document.querySelector('#toasts').textContent")
    # A new sign-in must start with an untested profile even in the same tab.
    visible("#passphrase").send_keys(password)
    click("#unlock-btn")
    button = visible('[data-action="test-one"][data-ref="secrets/demo"]')
    assert not browser.find_elements(By.CSS_SELECTOR, '#list a[href="#profile=secrets%2Fdeparting"]')
    assert button.is_enabled() and "Not tested" in visible("#main").text, (
        "The previous sign-in's profile result survived sign-out")
    click('[data-action="test-one"]')
    wait.until(lambda b: "1 secret" in visible("#main").text)
    print("Chromium verified fresh profile checks and delayed refresh handling across sign-out")
    click('[data-focus="description-input"]')
    field = visible("#description-input")
    field.clear()
    field.send_keys("Shared inbox saved")
    hold_save("describe-profile")
    click('[data-action="cancel-rename"]')
    click('[data-focus="description-input"]')
    finish_save("Description saved", "#description-input", "New draft")
    assert "Shared inbox saved" in visible("#main").text

    # Keep one draft open while another tab saves a new description.
    # Delay the first tab's response so we can inspect the committed state.
    first_tab = browser.current_window_handle
    profile_url = browser.current_url
    click('[data-focus="description-input"]')
    field = visible("#description-input")
    field.clear()
    field.send_keys("First tab draft")
    browser.switch_to.new_window("tab")
    browser.get(profile_url)
    click('[data-focus="description-input"]')
    field = visible("#description-input")
    field.clear()
    other_label = "Second tab <b>saved</b>"
    field.send_keys(other_label)
    click('form[data-submit="describe-profile"] button')
    wait.until(lambda b: other_label in visible("#main").text)
    browser.close()
    browser.switch_to.window(first_tab)
    wait.until(lambda b: b.execute_script("return window.activeCalls === 0"))
    hold_save("describe-profile")
    def saved_description():
        return browser.execute_async_script("""
            const done = arguments[0];
            fetch('/ui/api/profiles').then(r => r.json()).then(data => done(data.profiles[0].description));
        """)
    assert saved_description() == other_label, "A stale description replaced the second tab's edit"
    release_refresh()
    assert other_label in visible("#description-error").text
    assert not browser.find_elements(By.CSS_SELECTOR, "#description-error b")
    assert visible("#description-input").get_property("value") == "First tab draft"
    def check_conflict_log():
        errors = [log for log in browser.get_log("browser") if log["level"] == "SEVERE"]
        assert len(errors) == 1 and errors[0]["source"] == "network" and "409" in errors[0]["message"], errors

    check_conflict_log()
    # An older client can still clear the description. Replace must check
    # again if that happens while the owner reviews the first conflict.
    assert browser.execute_async_script("""
        const done = arguments[0];
        fetch('/ui/api/profiles/secrets/demo', {
            method: 'PATCH', headers: {'Content-Type': 'application/json'},
            body: JSON.stringify({description: ''})
        }).then(r => done(r.status));
    """) == 200
    click('form[data-submit="describe-profile"] button')
    wait.until(EC.text_to_be_present_in_element((By.ID, "description-error"), "The description was removed."))
    assert saved_description() in (None, "")
    assert visible("#description-input").get_property("value") == "First tab draft"
    check_conflict_log()
    # After seeing the conflicting value the owner can explicitly replace it.
    field = visible("#description-input")
    field.clear()
    field.send_keys("Shared inbox saved")
    replace = visible('form[data-submit="describe-profile"] button')
    assert replace.text == "Replace"
    replace.click()
    wait.until(lambda b: "Shared inbox saved" in visible("#main").text)
    assert saved_description() == "Shared inbox saved"
    print("Chromium verified conflicting descriptions preserve both the saved value and the owner's draft")
    hold_refresh()
    click('[data-focus="description-input"]')
    label = "Finance <b>example</b>"
    field = visible("#description-input")
    assert field.get_property("value") == "Shared inbox saved"
    field.clear()
    field.send_keys(label)
    # A CLI can hold the vault while an owner edits a description. Check
    # the actual form stays pending and a second browser call can complete.
    with open(home + "/vault/rust.lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        wait.until(lambda b: b.execute_script("return window.activeCalls === 0"))
        click('form[data-submit="describe-profile"] button')
        wait.until(lambda b: b.execute_script("return window.activeCalls > 0"))
        assert browser.execute_async_script("""
            const done = arguments[0];
            fetch('/ui/api/profiles', {signal: AbortSignal.timeout(2000)})
                .then(r => r.json()).then(data => done(data.profiles[0].description))
                .catch(() => done(null));
        """) == "Shared inbox saved"
    wait.until(lambda b: label in visible("#main").text)
    release_refresh()
    assert label in visible("#main").text, "A delayed refresh reverted the saved description"
    browser.refresh()
    wait.until(lambda b: label in visible("#main").text)
    client = dict(env, AGENTIO_HOME=home + "/client")
    login = subprocess.Popen([cli, "login", hub["url"], "--json", "--name", "\ufeff ", "--scope", "profiles:read"],
                             env=client, stdout=subprocess.PIPE, text=True)
    code = json.loads(login.stdout.readline())
    assert code["event"] == "code" and code["verifyUrl"].startswith(hub["url"] + "/ui#authorize=")
    browser.get(code["verifyUrl"])
    visible('form[data-submit="auth-approve"]')
    assert code["userCode"] in visible("#main").text
    assert socket.gethostname() in visible("#main").text
    # Hold a snapshot with the old waiting request and no paired machines.
    hold_refresh("/ui/api/authorize")
    # A CLI still polling during approval must not block other dashboard
    # calls or see its key before the vault write succeeds.
    with open(home + "/vault/rust.lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        wait.until(lambda b: b.execute_script("return window.activeCalls === 0"))
        click('form[data-submit="auth-approve"] .primary')
        wait.until(lambda b: b.execute_script("return window.activeCalls > 0"))
        wait.until(lambda b: b.execute_async_script("""
            const done = arguments[0];
            Promise.all(["authorize","keys"].map(path =>
                fetch("/ui/api/"+path, {signal: AbortSignal.timeout(2000)}).then(r => r.json())
            )).then(([a,k]) => done(a.requests.length === 0 && k.keys.length === 0))
              .catch(() => done(false));
        """))
        assert login.poll() is None
    wait.until(lambda b: "is connected" in visible("#main").text)
    assert login.wait(timeout=12) == 0
    assert "agio1." not in visible("#main").text
    status = json.loads(subprocess.check_output([cli, "status", "--no-test", "--json"], env=client))
    assert status["services"]["secrets"][0]["readOnly"]
    assert not status["canManageProfiles"]
    for tab in ["machines", "usage", "settings"]:
        click('[data-tab="' + tab + '"]')
        visible('[data-tab="' + tab + '"].on')
        wait.until(lambda b: tab in b.execute_script("return document.querySelector('#main').innerText + document.querySelector('#list').innerText").lower())
        wait.until(lambda b: b.execute_script("return window.activeCalls === 0"))
        if tab == "machines":
            visible('#list a[href^="#machine="]')
            release_refresh()
            assert len(browser.find_elements(By.CSS_SELECTOR, '#list a[href^="#machine="]')) == 1
            assert code["userCode"] not in visible("#main").text
            print("Chromium verified a delayed refresh cannot undo pairing or restore the waiting request")
        if tab == "usage":
            stats = " ".join(visible(".usage-stats").text.split())
            assert "1 of 7" in stats and "7 machines" in stats, stats
            assert len(browser.find_elements(By.CSS_SELECTOR, ".usage-chart rect")) == 7
            toggle = '[data-action="usage-more"][data-card="machines"]'
            assert visible(toggle).text == "Show 2 more"
            click(toggle)
            assert "Retired 5" in visible(".usage").text
            assert "Retired 6" not in visible(".usage").text
            assert visible(toggle).text == "Show fewer"
            click(toggle)
            assert "PRIVATE_" not in browser.page_source
            click('[data-action="usage-more"][data-card="profiles"]')
            click('.usage-rows a[href^="#profile="]')
            wait.until(lambda b: label in visible("#main").text)
    # The usage page was just cached. A dashboard rename should immediately
    # move both the history and its link, without waiting for cache expiry.
    owner = dict(env, AGENTIO_PASSPHRASE=password)
    def usage_profile(name):
        report = json.loads(subprocess.check_output(
            [cli, "usage", "--by", "profile", "--since", "30d", "--json"], env=owner, timeout=10))
        rows = [r for r in report["rows"] if r["group"].startswith("secrets/")]
        assert [r["group"] for r in rows] == ["secrets/" + name]
        link = '.usage-rows a[href="#profile=secrets%2F' + name + '"]'
        count = visible(link + ' .usage-count b').text
        assert int(count) == rows[0]["count"]
        return link

    click('[data-tab="profiles"]')
    click('#list a[href="#profile=secrets%2Fdemo"]')
    click('[data-action="start-rename"][data-key="profile:secrets/demo"]')
    field = visible("#rename-input")
    field.clear()
    field.send_keys("archive")
    click('form[data-submit="rename-profile"] button')
    visible('[data-action="delete-profile"][data-ref="secrets/archive"]')
    click('[data-tab="usage"]')
    link = usage_profile("archive")
    assert browser.execute_script("return window.usageReads") == 2
    click(link)
    wait.until(lambda b: label in visible("#main").text)
    # While an older report is in flight, rename from the CLI. Simulate
    # returning to this tab, then release the older report last.
    browser.refresh()
    visible('[data-action="delete-profile"][data-ref="secrets/archive"]')
    hold_refresh("/ui/api/usage", '[data-tab="usage"]')
    subprocess.run([cli, "profile", "rename", "secrets", "archive", "demo"],
                   env=owner, check=True, capture_output=True, timeout=10)
    browser.execute_script("document.dispatchEvent(new Event('visibilitychange'))")
    visible(".usage-stats")
    click('[data-action="usage-more"][data-card="profiles"]')
    link = usage_profile("demo")
    release_refresh()
    assert "archive" not in visible(".usage").text
    # Refresh the profile list again without changing names. Reuse the
    # valid report and the owner's expanded card.
    hold_refresh()
    release_refresh()
    assert browser.execute_script("return window.usageReads") == 2
    click(link)
    wait.until(lambda b: label in visible("#main").text)
    print("Chromium verified cached and delayed usage reports follow dashboard and CLI profile renames")

    # Apply changes in the owner UI and verify them from the paired CLI.
    def remote_status(settings, accepted=True):
        result = subprocess.run([cli, "status", "--no-test", "--json"], env=settings,
                                capture_output=True, timeout=10)
        if not accepted:
            assert result.returncode == 1 and b"vault hub rejected this token" in result.stderr
            return
        assert result.returncode == 0
        return json.loads(result.stdout)

    click('[data-tab="machines"]')
    click('#list a[href^="#machine="]')
    click('[data-action="start-rename"]')
    field = visible("#rename-input")
    field.clear()
    field.send_keys("Client <office>")
    hold_save("rename-machine")
    click('[data-action="cancel-rename"]')
    click('[data-action="edit-rate"]')
    field = visible("#rate-input")
    field.clear()
    field.send_keys("123")
    click('form[data-submit="save-rate"] .primary')
    wait.until(lambda b: "123/min" in visible("#main").text)
    click('[data-action="start-rename"]')
    finish_save("Renamed to Client <office>", "#rename-input", "Another machine name")
    assert "123/min" in visible("#main").text, "Late rename reverted the newer machine limit"
    wait.until(lambda b: "Client <office>" in visible("#main h1").text)
    click('[data-action="edit-scope"]')
    click('input[name="scope-scope"][value="some"]')
    hold_mutation('form[data-submit="save-scope"] .primary')
    click('[data-action="cancel-scope"]')
    click('[data-action="edit-scope"]')
    click('input[name="scope-scope"][value="some"]')
    click('input[name="scope-ref"][value="secrets/demo"]')
    release_refresh()
    wait.until(EC.text_to_be_present_in_element((By.ID, "toasts"), "Saved"))
    assert browser.execute_script("return document.querySelector('[name=scope-ref]')?.checked") is False, \
        "A late scope save closed the new draft"
    click('[data-action="cancel-scope"]')
    visible('[data-action="edit-scope"]')
    # Commit each operation at the daemon, then reverse response order.
    # No reload should be needed to see the same rights as the paired CLI.
    ro = 'input[data-change="machine-ro"]'
    manage = 'input[data-change="machine-manage"]'
    def toggle_control(selector):
        return "label:has(" + selector + ") > .text"

    def toggle_setting(selector):
        old = browser.find_element(By.CSS_SELECTOR, selector)
        click(toggle_control(selector))
        wait.until(EC.staleness_of(old))

    def assert_machine_rights():
        status = remote_status(client)
        assert not status["services"]["secrets"][0].get("readOnly", False)
        assert status["canManageProfiles"]
        assert not browser.find_element(By.CSS_SELECTOR, ro).is_selected(), "Read-only switch is stale"
        assert browser.find_element(By.CSS_SELECTOR, manage).is_selected(), "Management switch is stale"

    writes = browser.execute_script("return window.machineWrites")
    hold_mutation(toggle_control(ro))
    toggle_setting(manage)
    release_refresh()
    wait.until(EC.text_to_be_present_in_element((By.ID, "toasts"), "can write again"))
    assert_machine_rights()

    # Two clicks on the same permission can finish out of order too.
    hold_mutation(toggle_control(manage))
    toggle_setting(manage)
    # While the dashboard is reading back the two changes, commit a third.
    # A late read must not undo the newest permission in the browser.
    browser.execute_script("""
        const request = window.fetch;
        window.fetch = async (...args) => {
            const response = await request(...args);
            if (args[0] === '/ui/api/keys') {
                window.fetch = request;
                await new Promise(resolve => { window.resumeRead = resolve; });
            }
            return response;
        };
    """)
    release_refresh()
    wait.until(lambda b: b.execute_script("return typeof window.resumeRead === 'function'"))
    toggle_setting(ro)
    old = browser.find_element(By.CSS_SELECTOR, manage)
    browser.execute_script("window.resumeRead()")
    wait.until(EC.staleness_of(old))
    assert browser.find_element(By.CSS_SELECTOR, ro).is_selected(), "Late read reverted a newer permission"
    assert remote_status(client)["services"]["secrets"][0]["readOnly"]
    toggle_setting(ro)
    assert_machine_rights()

    # Let the previous switch notifications clear the rate button.
    wait.until(EC.invisibility_of_element_located((By.CSS_SELECTOR, "#toasts .toast")))
    click('[data-action="edit-scope"]')
    click('input[name="scope-scope"][value="all"]')
    click('[data-action="edit-rate"]')
    assert browser.find_element(By.CSS_SELECTOR, 'input[name="scope-scope"][value="all"]').is_selected()
    field = visible("#rate-input")
    field.clear()
    field.send_keys("117")
    click('input[name="unlimited"]')
    click('[data-action="cancel-scope"]')
    assert not visible("#rate-input").is_enabled()
    click('input[name="unlimited"]')
    assert visible("#rate-input").get_property("value") == "117"
    hold_save("save-rate")
    toggle_setting(ro)
    field = visible("#rate-input")
    assert field.get_property("value") == "117"
    field.clear()
    field.send_keys("118")
    release_refresh()
    wait.until(EC.text_to_be_present_in_element((By.ID, "toasts"), "117 requests a minute"))
    assert browser.execute_script("return document.querySelector('#rate-input')?.value") == "118", \
        "A late rate save discarded the new draft"
    click('[data-action="cancel-rate"]')
    assert "117/min" in visible("#main").text
    assert browser.find_element(By.CSS_SELECTOR, ro).is_selected(), "Late rate change reverted read-only"
    assert remote_status(client)["services"]["secrets"][0]["readOnly"]
    toggle_setting(ro)
    assert_machine_rights()
    assert browser.execute_script("return window.machineWrites") == writes + 9, "Unexpected machine PATCH count"
    print("Chromium and paired CLI verified overlapping permission switches and rate changes")
    # Explicit scope must exclude profiles added after the owner saved it.
    subprocess.run([cli, "secrets", "profile", "add", "--profile", "later", "--read-only"],
                   env=owner, check=True, stdout=subprocess.DEVNULL)
    subprocess.run([cli, "secrets", "profile", "add", "--profile", "backup", "--read-only"],
                   env=owner, check=True, capture_output=True, timeout=10)
    changed = remote_status(client)
    assert [row["profile"] for row in changed["services"]["secrets"]] == ["demo"]
    assert changed["canManageProfiles"] and not changed["services"]["secrets"][0].get("readOnly", False)
    hold_refresh("/ui/api/keys")
    click('[data-action="edit-rate"]')
    field = visible("#rate-input")
    field.clear()
    field.send_keys("999999")
    click('form[data-submit="save-rate"] .primary')
    visible("#rate-error")
    field = visible("#rate-input")
    field.clear()
    field.send_keys("41")
    click('form[data-submit="save-rate"] .primary')
    wait.until(lambda b: "41/min" in visible("#main").text)
    release_refresh()
    assert "41/min" in visible("#main").text, "A delayed refresh reverted the machine limit"
    print("Chromium verified saved descriptions and machine limits survive older dashboard responses")
    browser.refresh()
    wait.until(lambda b: "41/min" in visible("#main").text)
    assert "Client <office>" in visible("#main h1").text
    # Commit a read-only change after rotation, then deliver the older
    # replacement response. The replacement must reflect the newer rights.
    replace_key = '[data-action="replace-key"]'
    click(replace_key)
    hold_mutation("#confirm-ok", "POST")
    assert not visible(replace_key).is_enabled()
    toggle_setting(ro)
    assert not visible(replace_key).is_enabled()
    assert browser.find_element(By.CSS_SELECTOR, ro).is_selected()
    release_refresh()
    visible('[data-action="key-done"]')
    replacement = re.search(r"agio1\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+", visible("#main").text).group()
    click('[data-action="key-done"]')
    click("#confirm-ok")
    visible('[data-action="revoke-machine"]')
    assert replacement not in browser.page_source
    remote_status(client, False)
    renewed = dict(client, AGENTIO_TOKEN=replacement)
    updated = remote_status(renewed)
    assert updated["canManageProfiles"] and updated["services"]["secrets"][0]["readOnly"]
    assert browser.find_element(By.CSS_SELECTOR, ro).is_selected(), "Late replacement reverted read-only"
    assert visible(replace_key).is_enabled()
    toggle_setting(ro)
    assert not remote_status(renewed)["services"]["secrets"][0].get("readOnly", False)
    print("Chromium and paired CLI verified replacement preserves a newer read-only change")

    # Exercise scope edits from the matrix and follow them through profile CRUD.
    def profiles():
        return sorted(row["profile"] for row in remote_status(renewed)["services"]["secrets"])

    def cell(name):
        return '[data-action="toggle-cell"][data-ref="secrets/' + name + '"]'

    def change_access(name, level):
        click(cell(name))
        wait.until(EC.text_to_be_present_in_element((By.CSS_SELECTOR, cell(name)), level))

    browser.get(hub["url"] + "/ui#access")
    assert visible(cell("demo")).text == "Write"
    assert visible(cell("later")).text == "None"
    click(cell("demo"))
    assert visible(".toast.error a").text == "Revoke instead"
    assert profiles() == ["demo"]
    change_access("later", "Read")
    assert profiles() == ["demo", "later"]
    change_access("backup", "Read")
    assert profiles() == ["backup", "demo", "later"]
    # Keep an edit open in one tab while another removes a different
    # profile. Neither the matrix nor the machine form may restore it.
    first_tab = browser.current_window_handle
    for editor in ("form", "matrix"):
        if editor == "form":
            click('th a[href^="#machine="]')
            click('[data-action="edit-scope"]')
            click('input[name="scope-ref"][value="secrets/backup"]')
        else:
            browser.execute_script("""
                const request = window.fetch;
                window.fetch = async (...args) => {
                    if (args[0].startsWith('/ui/api/keys/') && args[1]?.method === 'PATCH') {
                        window.fetch = request;
                        await new Promise(resolve => { window.sendEdit = resolve; });
                    }
                    return request(...args);
                };
            """)
            click(cell("backup"))
            wait.until(lambda b: b.execute_script("return typeof window.sendEdit === 'function'"))
        browser.switch_to.new_window("tab")
        browser.get(hub["url"] + "/ui#access")
        change_access("demo", "None")
        assert profiles() == ["backup", "later"]
        browser.close()
        browser.switch_to.window(first_tab)
        wait.until(lambda b: b.execute_script("return window.activeCalls === 0"))
        if editor == "form":
            # A redraw must preserve both the selection and the scope the
            # owner originally saw, even after the visibility refresh.
            click('[data-action="edit-rate"]')
            click('[data-action="cancel-rate"]')
            selected = browser.execute_script("""
                return [...document.querySelectorAll('input[name=scope-ref]:checked')].map(e => e.value).sort()
            """)
            assert selected == ["secrets/demo", "secrets/later"], selected
            click('form[data-submit="save-scope"] .primary')
        else:
            browser.execute_script("window.sendEdit()")
        wait.until(lambda b: b.execute_script("return window.activeCalls === 0"))
        assert profiles() == ["backup", "later"], f"Stale {editor} restored a removed profile"
        wait.until(lambda b: "Access changed" in visible("#toasts").text)
        errors = [log for log in browser.get_log("browser") if log["level"] == "SEVERE"]
        assert len(errors) == 1 and errors[0]["source"] == "network", errors
        assert "409 (Conflict)" in errors[0]["message"], errors
        browser.get(hub["url"] + "/ui#access")
        assert visible(cell("demo")).text == "None"
        assert visible(cell("backup")).text == "Read"
        change_access("demo", "Write")
    print("Chromium and paired CLI verified stale edits in two tabs cannot restore removed profiles")
    # Hold the reply after the hub commits the first removal. The next
    # click must not send the old list and silently restore that access.
    def overlap_removals(lose_reply):
        browser.execute_script("""
            const request = window.fetch, loseReply = arguments[0];
            window.scopes = [];
            window.fetch = async (...args) => {
                if (!args[0].startsWith('/ui/api/keys/') || args[1]?.method !== 'PATCH')
                    return request(...args);
                window.scopes.push(JSON.parse(args[1].body).allowedProfiles);
                const first = window.scopes.length === 1;
                const response = await request(...args);
                if (first) await new Promise(resolve => { window.finishRemoval = resolve; });
                if (first && loseReply) {
                    window.fetch = request;
                    throw new TypeError("Simulated connection loss after commit");
                }
                if (!first) window.fetch = request;
                return response;
            };
        """, lose_reply)
        click(cell("demo"))
        wait.until(lambda b: b.execute_script("return typeof window.finishRemoval === 'function'"))
        assert profiles() == ["backup", "later"]
        # Filtering redraws the table while the first change is pending.
        visible("#profile-filter").send_keys("s")
        click(cell("backup"))
        for name in ("demo", "backup"):
            assert not visible(cell(name)).is_enabled()
        browser.execute_script("window.finishRemoval()")

    overlap_removals(True)
    wait.until(lambda b: "Remaining changes cancelled" in visible("#toasts").text)
    assert profiles() == ["backup", "later"]
    assert browser.execute_script("return window.scopes") == [["secrets/backup", "secrets/later"]]
    browser.refresh()
    assert visible(cell("demo")).text == "None"
    change_access("demo", "Write")
    assert profiles() == ["backup", "demo", "later"]
    overlap_removals(False)
    wait.until(lambda b: b.execute_script("return window.scopes.length === 2 && window.activeCalls === 0"))
    assert profiles() == ["later"], "The second removal restored access to the first profile"
    assert browser.execute_script("return window.scopes") == [["secrets/backup", "secrets/later"], ["secrets/later"]]
    for name in ("demo", "backup"):
        wait.until(EC.element_to_be_clickable((By.CSS_SELECTOR, cell(name))))
        assert visible(cell(name)).text == "None"
    print("Chromium and paired CLI verified two overlapping access removals across a table redraw")
    subprocess.run([cli, "secrets", "profile", "remove", "--profile", "backup"],
                   env=owner, check=True, capture_output=True, timeout=10)
    click('th a[href="#profile=secrets%2Flater"]')
    # A writable machine still respects the profile restriction. Only the
    # owner runs the command shown in the dashboard, in the disposable vault.
    update = ["secrets", "profile", "update", "--profile", "later", "--no-read-only"]
    hint = "agentio " + " ".join(update)
    wait.until(EC.text_to_be_present_in_element((By.ID, "main"), hint))
    assert remote_status(renewed)["services"]["secrets"][0]["readOnly"]
    write = [cli, "secrets", "set", "EXAMPLE", "synthetic-value", "--profile", "later"]
    denied = subprocess.run(write, env=renewed, capture_output=True, timeout=10)
    assert denied.returncode != 0 and b'profile "later" is read-only' in denied.stderr
    assert json.loads(subprocess.check_output([cli, "secrets", "list", "--profile", "later", "--json"],
                                             env=owner, timeout=10)) == {"keys": []}
    subprocess.run([cli, *update], env=owner, check=True, capture_output=True, timeout=10)
    browser.refresh()
    wait.until(EC.text_to_be_present_in_element((By.ID, "main"), "Can write."))
    assert hint not in visible("#main").text
    subprocess.run(write, env=renewed, check=True, capture_output=True, timeout=10)
    # Hold the real check response until the owner has renamed the profile.
    browser.execute_script("""
        const request = window.fetch;
        window.fetch = async (...args) => {
            const response = await request(...args);
            if (args[0] === '/ui/api/profiles/secrets/later/status') {
                window.fetch = request;
                await new Promise(resolve => { window.releaseCheck = resolve; });
            }
            return response;
        };
    """)
    click('[data-action="test-one"][data-ref="secrets/later"]')
    wait.until(lambda b: b.execute_script("return typeof window.releaseCheck === 'function'"))
    click('[data-action="start-rename"][data-key="profile:secrets/later"]')
    field = visible("#rename-input")
    field.clear()
    field.send_keys("demo")
    # A conflict belongs to the submitted name. Keep a replacement draft
    # free of the old field error even when the editor was never closed.
    hold_save("rename-profile")
    field = visible("#rename-input")
    field.clear()
    field.send_keys("fresh")
    release_refresh()
    wait.until(EC.text_to_be_present_in_element((By.ID, "toasts"), "Profile secrets/demo already exists"))
    assert not browser.find_elements(By.ID, "rename-error")
    field = visible("#rename-input")
    assert field.get_property("value") == "fresh"
    field.clear()
    field.send_keys("demo")
    click('form[data-submit="rename-profile"] button')
    assert "Profile secrets/demo already exists" in visible("#rename-error").text
    # Chromium reports the deliberate rejected PATCH as a network error.
    errors = [log for log in browser.get_log("browser") if log["level"] == "SEVERE"]
    assert len(errors) == 2, errors
    for error in errors:
        assert error["source"] == "network", errors
        assert error["message"].startswith(hub["url"] + "/ui/api/profiles/secrets/later - "), errors
        assert "400 (Bad Request)" in error["message"], errors
    assert profiles() == ["later"]
    field = visible("#rename-input")
    field.clear()
    field.send_keys("renamed")
    click('form[data-submit="rename-profile"] button')
    visible('[data-action="delete-profile"][data-ref="secrets/renamed"]')
    assert profiles() == ["renamed"]
    test_renamed = '[data-action="test-one"][data-ref="secrets/renamed"]'
    assert not visible(test_renamed).is_enabled()
    browser.execute_script("window.releaseCheck()")
    wait.until(EC.element_to_be_clickable((By.CSS_SELECTOR, test_renamed)),
               "The renamed profile stayed in Testing after the response arrived")
    assert "Working" in visible("#main").text and "1 secret" in visible("#main").text
    for settings in (owner, renewed):
        assert subprocess.check_output([cli, "secrets", "get", "EXAMPLE", "--profile", "renamed"],
                                       env=settings, timeout=10) == b"synthetic-value"
    assert "synthetic-value" not in browser.page_source
    print("Chromium verified profile restrictions, owner updates and paired CLI writes across a rename")
    click('[data-action="start-rename"][data-key="profile:secrets/renamed"]')
    field = visible("#rename-input")
    field.clear()
    field.send_keys("moved")
    hold_save("rename-profile")
    click('#list a[href="#profile=secrets%2Fdemo"]')
    click('[data-focus="description-input"]')
    finish_save("Renamed to moved", "#description-input", "Keep this draft")
    assert browser.current_url.endswith("#profile=secrets%2Fdemo")
    assert profiles() == ["moved"]
    print("Chromium verified delayed profile and machine saves preserve newer drafts and navigation")
    browser.get(hub["url"] + "/ui#access")
    change_access("demo", "Write")
    click('th a[href="#profile=secrets%2Fmoved"]')
    click('[data-action="delete-profile"][data-ref="secrets/moved"]')
    hold_mutation("#confirm-ok", "DELETE")
    assert profiles() == ["demo"]
    click('#list a[href="#profile=secrets%2Fdemo"]')
    click('[data-focus="description-input"]')
    finish_save("Deleted secrets/moved", "#description-input", "Draft during deletion")
    assert browser.current_url.endswith("#profile=secrets%2Fdemo")
    assert not browser.find_elements(By.CSS_SELECTOR, '#list a[href="#profile=secrets%2Fmoved"]')
    assert saved_description() == label
    print("Chromium verified a delayed deletion preserves the current profile and description draft")
    # When the owner stays on the deleted profile, return to the list.
    subprocess.run([cli, "secrets", "profile", "add", "--profile", "temporary"],
                   env=owner, check=True, capture_output=True, timeout=10)
    browser.refresh()
    click('#list a[href="#profile=secrets%2Ftemporary"]')
    click('[data-action="delete-profile"][data-ref="secrets/temporary"]')
    click("#confirm-ok")
    wait.until(EC.url_contains("#profiles"))
    assert profiles() == ["demo"]
    click('[data-tab="machines"]')
    click('#list a[href^="#machine="]')
    click('[data-action="revoke-machine"]')
    click("#confirm-ok")
    wait.until(lambda b: "is revoked" in visible("#main").text)
    remote_status(renewed, False)

    # Use another machine so the first rejection above still tests
    # revocation of a working key independently of replacement.
    subprocess.run([cli, "key", "create", "Temporary machine", "--url", hub["url"],
                    "--profiles", "secrets/demo"], env=owner, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10)
    browser.refresh()
    click('#list a[href^="#machine="]')
    wait.until(EC.text_to_be_present_in_element((By.CSS_SELECTOR, "#main h1"), "Temporary machine"))
    # A late replacement must not open the installation page after revocation.
    click(replace_key)
    hold_mutation("#confirm-ok", "POST")
    click('[data-action="revoke-machine"]')
    click("#confirm-ok")
    wait.until(lambda b: "is revoked" in visible("#main").text)
    release_refresh()
    assert "is revoked" in visible("#main").text
    assert browser.execute_async_script("""
        const done = arguments[0];
        fetch('/ui/api/keys').then(r => r.json()).then(data => done(data.keys.length));
    """) == 0
    assert not browser.find_elements(By.CSS_SELECTOR, '[data-action="key-done"]')
    print("Chromium verified a delayed replacement cannot reopen a revoked machine")
    click('[data-tab="settings"]')
    click('[data-action="lock"]')
    click("#confirm-ok")
    visible("#passphrase")
    assert label not in browser.page_source
    # Add a pager while locked so it appears in the next Settings session.
    pager = HTTPServer(("127.0.0.1", 0), Pager)
    Thread(target=pager.serve_forever, daemon=True).start()
    subprocess.run([cli, "pagerio", "profile", "add", "--profile", "phone", "--url",
                    f"http://127.0.0.1:{pager.server_port}/p/FixturePhone0001"],
                   env=dict(env, AGENTIO_PASSPHRASE=password), check=True, stdout=subprocess.DEVNULL)
    # WebAuthn requires a domain. Use the same daemon on localhost with a
    # fresh browser session and a disposable, PRF-capable platform authenticator.
    browser.execute_cdp_cmd("WebAuthn.enable", {})
    authenticator = browser.execute_cdp_cmd("WebAuthn.addVirtualAuthenticator", {"options": {
        "protocol": "ctap2", "ctap2Version": "ctap2_1", "transport": "internal",
        "hasResidentKey": True, "hasUserVerification": True, "hasPrf": True,
        "isUserVerified": True, "automaticPresenceSimulation": True
    }})
    browser.get(hub["url"].replace("127.0.0.1", "localhost") + "/ui#settings")
    visible("#passphrase").send_keys(password)
    click("#unlock-btn")
    click('[data-tab="settings"]')
    notify = '[data-change="passkey-notify"]'
    send_test = '[data-action="passkey-notify-test"]'
    assert not visible(send_test).is_enabled()
    Select(visible(notify)).select_by_value("phone")
    click(send_test)
    wait.until(lambda b: len(pages) == 1 and b.execute_script("return window.activeCalls === 0"))
    public_url = hub["url"].replace("127.0.0.1", "localhost") + "/ui"
    assert pages[0]["url"] == public_url and pages[0]["title"] == "agentio test"
    assert "FixturePhone0001" not in browser.page_source
    name = visible("#passkey-name")
    name.clear()
    name.send_keys("Docker passkey")
    visible("#passkey-passphrase").send_keys(password)
    click("#passkey-add")
    remove = '[data-action="remove-passkey"][data-name="Docker passkey"]'
    visible(remove)
    click('[data-action="lock"]')
    click("#confirm-ok")
    click("#passkey-btn")
    click('[data-tab="settings"]')
    click(remove)
    click("#confirm-ok")
    wait.until(lambda b: "No passkeys yet." in visible("#main").text)
    click('[data-action="lock"]')
    click("#confirm-ok")
    visible("#passphrase")
    wait.until(lambda b: b.execute_script("return window.activeCalls === 0"))
    assert not browser.find_element(By.ID, "passkey-btn").is_displayed()
    browser.execute_cdp_cmd("WebAuthn.removeVirtualAuthenticator", authenticator)
    browser.execute_cdp_cmd("WebAuthn.disable", {})
    print("Chromium verified passkey enrollment, vault unlock and removal")
    # The locked daemon must be able to page without the vault passphrase.
    daemon.terminate()
    daemon.wait(timeout=10)
    daemon = subprocess.Popen([cli, "daemon", "start", "--host", "127.0.0.1",
                               "--port", str(urlsplit(hub["url"]).port), "--json"],
                              env=env, stdout=subprocess.PIPE, text=True)
    assert json.loads(daemon.stdout.readline())["locked"]
    wait.until(lambda b: len(pages) == 2)
    assert pages[1]["url"] == public_url and pages[1]["title"] == "agentio hub restarted"
    browser.refresh()
    visible("#passphrase").send_keys(password)
    click("#unlock-btn")
    click('[data-tab="settings"]')
    assert Select(visible(notify)).first_selected_option.get_attribute("value") == "phone"
    Select(visible(notify)).select_by_value("")
    wait.until(lambda b: not visible(send_test).is_enabled())
    print("Chromium verified test pages, locked restart delivery and notification removal")
    # Refresh a real stored catalog while the dashboard is unlocked.
    mcp = HTTPServer(("127.0.0.1", 0), Catalog)
    Thread(target=mcp.serve_forever, daemon=True).start()
    endpoint = f"http://127.0.0.1:{mcp.server_port}/mcp"

    def update_catalog(*args):
        subprocess.run([cli, *args], env=dict(env, AGENTIO_PASSPHRASE=password),
                       check=True, stdout=subprocess.DEVNULL, timeout=15)

    update_catalog("mcp", "add", "warehouse", endpoint, "--profile", "lab",
                   "--bearer", "PRIVATE_BEARER", "--read-only")
    Catalog.changed = True
    update_catalog("warehouse", "refresh", "--profile", "lab")
    browser.get(public_url + "#profile=warehouse%2Flab")
    browser.refresh()
    wait.until(lambda b: "edit-item" in visible("#main").text)
    panel = visible("#main").text
    assert "2 tools: 1 read, 1 write" in panel, panel
    assert "agentio warehouse refresh --profile lab --accept-changes" in panel, panel
    assert visible(f'#main a[href="{endpoint}"]')
    assert "PRIVATE_BEARER" not in browser.page_source
    update_catalog("warehouse", "refresh", "--profile", "lab", "--accept-changes")
    browser.refresh()
    wait.until(lambda b: "2 tools: 2 read, 0 write" in visible("#main").text)
    assert "--accept-changes" not in visible("#main").text
    assert "PRIVATE_BEARER" not in browser.page_source
    print("Chromium verified MCP catalog changes, held tools and accepted access")
    errors = [log for log in browser.get_log("browser") if log["level"] == "SEVERE"]
    assert not errors, errors
    print("Chromium verified connection steps, usage charts, filters, profile links, unlock, profile test, escaped description, persistence, scoped CLI approval, machine edits, rotation, access matrix, profile rename and deletion, revocation, navigation and lock")
except Exception:
    if browser:
        print(browser.get_log("browser")[-5:])
        print(re.sub(r"agio1[.\w-]+", "[redacted]", browser.find_element(By.TAG_NAME, "body").text)[:750])
    raise
finally:
    if mcp:
        mcp.shutdown()
        mcp.server_close()
    if pager:
        pager.shutdown()
        pager.server_close()
    if login and login.poll() is None:
        login.terminate()
        login.wait(timeout=5)
    if browser:
        browser.quit()
    daemon.terminate()
    daemon.wait(timeout=10)
