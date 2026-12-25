"""Exercise the standalone Rust daemon using a disposable Chromium profile."""
import json
import os
import sqlite3
import subprocess
import time
import tempfile
from pathlib import Path
from selenium import webdriver
from selenium.webdriver.chrome.service import Service
from selenium.webdriver.common.by import By
from selenium.webdriver.support.ui import WebDriverWait
from selenium.webdriver.support import expected_conditions as EC

assert Path("/.dockerenv").exists()
home = tempfile.mkdtemp()
password = "synthetic dashboard fixture"
cli = "/usr/local/bin/agentio"
env = dict(os.environ, HOME=home, AGENTIO_HOME=home + "/vault", AGENTIO_KEEPALIVE_HOURS="0",
           AGENTIO_PASSPHRASE=password, AGENTIO_NO_AUTO_UPDATE="1")
for command in (["vault", "init", "--no-migrate"], ["secrets", "profile", "add", "--profile", "demo"],
                ["secrets", "set", "PRIVATE_NAME", "PRIVATE_VALUE"]):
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
try:
    hub = json.loads(daemon.stdout.readline())
    assert hub["locked"]
    options = webdriver.ChromeOptions()
    for arg in ("--headless", "--no-sandbox", "--disable-dev-shm-usage", "--disable-background-networking",
                "--window-size=1440,960", "--force-prefers-reduced-motion", "--user-data-dir=" + home + "/browser"):
        options.add_argument(arg)
    options.set_capability("goog:loggingPrefs", {"browser": "ALL"})
    browser = webdriver.Chrome(service=Service("/usr/bin/chromedriver"), options=options)
    wait = WebDriverWait(browser, 12)
    def visible(css):
        return wait.until(EC.visibility_of_element_located((By.CSS_SELECTOR, css)))
    def click(css):
        wait.until(EC.element_to_be_clickable((By.CSS_SELECTOR, css))).click()
    # Wait for background navigation requests before the next browser action.
    browser.execute_cdp_cmd("Page.addScriptToEvaluateOnNewDocument", {"source": """
        window.activeCalls = 0;
        const fetchNative = window.fetch;
        window.fetch = (...args) => {
            window.activeCalls++;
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
    assert "plosson/agentio-rust.git" in panel and "agentio login " + hub["url"] in panel
    click('[data-action="connect-tab"][data-tab="mcp"]')
    assert hub["url"] + "/mcp" in visible(".connect-panel").text
    click('[data-tab="profiles"]')
    click('#list a[href^="#profile="]')
    click('[data-action="test-one"]')
    wait.until(lambda b: "Working" in visible("#main").text)
    assert "1 secret" in visible("#main").text
    assert "PRIVATE_" not in browser.page_source
    click('[data-focus="description-input"]')
    label = "Finance <b>example</b>"
    visible("#description-input").send_keys(label)
    click('form[data-submit="describe-profile"] button')
    wait.until(lambda b: label in visible("#main").text)
    browser.refresh()
    wait.until(lambda b: label in visible("#main").text)
    client = dict(env, AGENTIO_HOME=home + "/client")
    login = subprocess.Popen([cli, "login", hub["url"], "--json", "--scope", "profiles:read"],
                             env=client, stdout=subprocess.PIPE, text=True)
    code = json.loads(login.stdout.readline())
    assert code["event"] == "code" and code["verifyUrl"].startswith(hub["url"] + "/ui#authorize=")
    browser.get(code["verifyUrl"])
    visible('form[data-submit="auth-approve"]')
    assert code["userCode"] in visible("#main").text
    click('form[data-submit="auth-approve"] .primary')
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
    click('[data-action="lock"]')
    click("#confirm-ok")
    visible("#passphrase")
    assert label not in browser.page_source
    errors = [log for log in browser.get_log("browser") if log["level"] == "SEVERE"]
    assert not errors, errors
    print("Chromium verified connection steps, usage charts, filters, profile links, unlock, profile test, escaped description, persistence, scoped CLI approval, navigation and lock")
except Exception:
    if browser:
        print(browser.get_log("browser")[-5:])
        print(browser.find_element(By.TAG_NAME, "body").text[:750])
    raise
finally:
    if login and login.poll() is None:
        login.terminate()
        login.wait(timeout=5)
    if browser:
        browser.quit()
    daemon.terminate()
    daemon.wait(timeout=10)
