"""First-run dashboard and CLI handoff in both directions, using only Docker fixtures."""
import json
import os
import shlex
import sqlite3
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import quote

from selenium import webdriver
from selenium.common.exceptions import StaleElementReferenceException
from selenium.webdriver.chrome.service import Service
from selenium.webdriver.common.by import By
from selenium.webdriver.support import expected_conditions as EC
from selenium.webdriver.support.ui import WebDriverWait
from dashboard_renewal import exercise_renewal

assert Path("/.dockerenv").exists()
assert not Path("/proc/net/route").read_text().splitlines()[1:]
bun = ["/usr/local/bin/bun", "/work/src/index.ts"]
rust = ["/usr/local/bin/agentio"]
catalog = json.loads(Path("/work/catalog.json").read_text())
services = {k for k, spec in catalog["plugins"].items() if spec.get("admin", {}).get("addable")}
assert len(services) == 33
assert {f"{service} profile add" for service in services} == {
    path for path in catalog["help"] if path.endswith(" profile add")
}


def check_repairs(browser, name, vault):
    before = vault.read_bytes()
    wait = WebDriverWait(browser, 5, poll_frequency=0.05)
    callbacks = []
    commands = {}
    for mode in ("browser", "denied", "allowed"):
        if mode != "browser":
            browser.execute_script("""
                window.calls = [];
                window.agentioCompanion = {
                    present: true, canManageProfiles: arguments[0],
                    reauth(...args) { window.calls.push(args); }
                };
            """, mode == "allowed")
        for service in sorted(services):
            admin = catalog["plugins"][service]["admin"]
            ref = service + "/" + name
            browser.execute_script("location.hash = arguments[0]", "profile=" + quote(ref, safe=""))
            # Background reports can replace the whole panel. Read its controls
            # and dispatch both clicks in one browser task on the same DOM.
            panel = wait.until(lambda b: b.execute_script("""
                const root = document.querySelector('#main .columns > section');
                if (root?.querySelector('[data-action="test-one"]')?.dataset.ref !== arguments[0])
                    return null;
                const buttons = root.querySelectorAll('[data-action="reauth-in-app"]');
                const commands = Array.from(root.querySelectorAll('.command'), block => [
                    block.querySelector('code').innerText, block.querySelector('button').dataset.text
                ]);
                const result = {text: root.innerText, count: buttons.length, commands};
                if (buttons.length === 1 && arguments[1]) {
                    const button = buttons[0];
                    result.label = button.innerText;
                    result.ref = button.dataset.ref;
                    window.agentioCompanion.canManageProfiles = false;
                    button.click();
                    result.denied = window.calls.slice();
                    window.agentioCompanion.canManageProfiles = true;
                    button.click();
                    result.allowed = window.calls.slice();
                }
                return result;
            """, ref, mode == "allowed"), message=ref)
            assert "This profile has no credentials yet." in panel["text"], ref
            if mode == "allowed" and admin["reauth"]:
                assert panel["count"] == 1 and not panel["commands"], ref
                assert panel["label"] == "Sign in again" and panel["ref"] == ref, ref
                assert panel["denied"] == callbacks, ref
                callbacks.append([service, name, admin["displayName"]])
                assert panel["allowed"] == callbacks, ref
            else:
                assert panel["count"] == 0 and len(panel["commands"]) == 1, (mode, ref)
                command, copy = panel["commands"][0]
                assert copy == command, ref
                expected = (["agentio", "profile", "reauth", service, name] if admin["reauth"]
                            else ["agentio", service, "profile", "add", "--profile", name])
                assert shlex.split(command) == expected, (ref, command)
                assert commands.setdefault(service, command) == command
        if mode != "browser":
            assert browser.execute_script("return window.calls") == callbacks
        assert vault.read_bytes() == before, mode
    print(len(commands), "repair commands and", len(callbacks), "Companion sign-in callbacks matched")
    return commands, callbacks


def exercise(server, client, home):
    env = dict(os.environ, HOME=home, AGENTIO_HOME=home + "/config", AGENTIO_TOKEN="",
               AGENTIO_PASSPHRASE="first run browser fixture", NODE_ENV="test",
               AGENTIO_NO_AUTO_UPDATE="1", AGENTIO_KEEPALIVE_HOURS="0")

    def run(*args, stdin="", binary=client):
        return subprocess.run([*binary, *args], input=stdin, env=env, text=True,
                              capture_output=True, timeout=15, check=True).stdout

    run("vault", "init", "--no-migrate")
    def launch(binary):
        return subprocess.Popen([*binary, "daemon", "start", "--host", "127.0.0.1", "--port", "0", "--json"],
                                env=dict(env, AGENTIO_PASSPHRASE=""), stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, text=True)

    daemon = launch(server)
    browser = None
    try:
        hub = json.loads(daemon.stdout.readline())
        options = webdriver.ChromeOptions()
        for arg in ("--headless", "--no-sandbox", "--disable-dev-shm-usage", "--disable-background-networking",
                    "--window-size=1440,960", "--force-prefers-reduced-motion", "--user-data-dir=" + home + "/browser"):
            options.add_argument(arg)
        browser = webdriver.Chrome(service=Service("/usr/bin/chromedriver"), options=options)
        wait = WebDriverWait(browser, 10, ignored_exceptions=(StaleElementReferenceException,))

        def visible(css):
            return wait.until(EC.visibility_of_element_located((By.CSS_SELECTOR, css)))

        def click(css):
            wait.until(EC.element_to_be_clickable((By.CSS_SELECTOR, css))).click()

        def contains(css, text):
            wait.until(EC.text_to_be_present_in_element((By.CSS_SELECTOR, css), text))

        def command(css, service):
            # Compare the copy button with what the user sees. Only fixed
            # arguments are executed, never a shell string from the page.
            expected = f"agentio {service} profile add"
            assert visible(css + " code").text == expected
            assert visible(css + " button").get_attribute("data-text") == expected

        def unlock(hub, route=""):
            assert hub["locked"]
            browser.get(hub["url"] + "/ui" + route)
            visible("#passphrase").send_keys(env["AGENTIO_PASSPHRASE"])
            click("#unlock-btn")

        unlock(hub)
        contains(".greeting", "Add your first profile")
        click('[data-action="all-services"]')
        cards = '[data-action="add-service"]'
        assert {e.get_attribute("data-service") for e in browser.find_elements(By.CSS_SELECTOR, cards)} == services
        browser.execute_script("""
            window.adds = [];
            window.agentioCompanion = {
                present: true, canManageProfiles: true,
                addProfile(...args) { window.adds.push(args); }
            };
        """)
        for service in sorted(services):
            click(cards + f'[data-service="{service}"]')
        assert browser.execute_script("return window.adds") == [
            [service, catalog["plugins"][service]["admin"]["displayName"]] for service in sorted(services)
        ]
        browser.execute_script("delete window.agentioCompanion")
        for service in sorted(services - {"secrets"}) + ["secrets"]:
            click(cards + f'[data-service="{service}"]')
            command("#add-dialog .command", service)
            if service != "secrets":
                # The same dialog is reused. Its close event is queued for
                # the next frame and must finish before the next open.
                browser.execute_script("""
                    window.dialogClosed = new Promise(resolve =>
                        document.getElementById('add-dialog').addEventListener(
                            'close', () => resolve(true), {once: true}));
                """)
                click('#add-dialog button[value="close"]')
                assert browser.execute_script("return window.dialogClosed")
        run("secrets", "profile", "add")
        run("secrets", "set", "EXAMPLE", "synthetic-first-value")
        click('#add-dialog button[value="check"]')
        contains("#toasts", "Added secrets/default")
        click('#main a[href="#add"]')
        visible("#service-filter").send_keys("sql")
        click('[data-action="pick-service"][data-service="sql"]')
        command("#main section:not(.mcp-server) .command", "sql")
        db = Path(home, "reports.db")
        with sqlite3.connect(db) as connection:
            connection.execute("CREATE TABLE reports (id INTEGER)")
        connection.close()
        name = "Team #1"
        ref = "sql/" + name
        run("sql", "profile", "add", "--profile", name, "--read-only", stdin=f"sqlite://{db}?mode=ro\n")
        click('[data-action="check-again"]')
        contains("#toasts", "Added " + ref)
        click('[data-tab="overview"]')
        # A dashboard load should not open a database or recreate missing files.
        backup = db.with_suffix(".backup")
        db.rename(backup)
        click('#main [data-action="test-all"]')
        contains("#main", "1 of 2 failed")
        assert not db.exists()
        click('#main a[href="#profile=' + quote(ref, safe="") + '"]')
        contains("#main", "The last test failed")
        contains("#main", "agentio sql profile add --profile 'Team #1'")
        backup.rename(db)
        click('[data-action="test-one"]')
        contains("#main", "Working")
        assert "The last test failed" not in visible("#main").text
        click('[data-tab="overview"]')
        contains("#main", "All 2 working")
        assert "synthetic-first-value" not in browser.page_source
        browser.refresh()
        contains("#main", "Not tested in this session")
        click('#main a[href="#profile=' + quote(ref, safe="") + '"]')
        click('[data-focus="description-input"]')
        description = "Reports & forecasts <2026>"
        visible("#description-input").send_keys(description)
        click('form[data-submit="describe-profile"] button')
        contains(".description", description)

        # Switch implementations on the same vault without an export or import.
        daemon.terminate()
        daemon.wait(timeout=10)
        daemon = launch(client)
        unlock(json.loads(daemon.stdout.readline()), "#profile=" + quote(ref, safe=""))
        contains(".description", description)
        contains("#main", "Read-only.")
        click('[data-action="test-one"]')
        contains("#main", "Working")
        for binary in (client, server):
            rows = json.loads(run("status", "--no-test", "--json", binary=binary))["services"]["sql"]
            assert len(rows) == 1 and rows[0]["profile"] == name
            assert rows[0]["description"] == description and rows[0]["readOnly"]
            assert run("secrets", "get", "EXAMPLE", binary=binary) == "synthetic-first-value"
            assert "reports" in run("sql", "query", "SELECT name FROM sqlite_master", "--profile", name, binary=binary)
        print(server[0], "dashboard and", client[0], "CLI matched 33 setup commands, discovery, repair and daemon handoff")
        exercise_renewal(browser, wait, env, client, server, click, contains, visible)

        daemon.terminate()
        daemon.wait(timeout=10)
        env["AGENTIO_HOME"] = home + "/repairs"
        run("vault", "init", "--no-migrate")
        name = "Équipe #1's +50%"
        profiles = {service: [name] for service in services}
        subprocess.run([bun[0], "-e", """
            import { updateVault } from "./src/vault/vault";
            await updateVault(v => { v.config.profiles = JSON.parse(process.env.PROFILES); });
        """], cwd="/work", env=dict(env, PROFILES=json.dumps(profiles)), check=True, timeout=15)
        daemon = launch(server)
        unlock(json.loads(daemon.stdout.readline()))
        visible('#main [data-action="test-all"]')
        return check_repairs(browser, name, Path(env["AGENTIO_HOME"], "vault.enc"))
    finally:
        if browser:
            browser.quit()
        daemon.terminate()
        daemon.wait(timeout=10)


results = []
for server, client in [(bun, rust), (rust, bun)]:
    with tempfile.TemporaryDirectory() as home:
        results.append(exercise(server, client, home))
assert results[0] == results[1]
