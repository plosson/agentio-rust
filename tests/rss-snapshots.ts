// Run via tests/rss-live.sh --snapshots. Only the downloader has network access.
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync } from "node:fs";

assert(existsSync("/.dockerenv"));
const feeds = [
  "https://blog.rust-lang.org/feed.xml",
  "https://www.nasa.gov/feed/",
  "https://blog.python.org/feeds/posts/default",
  "https://planet.debian.org/rss20.xml",
  "https://feeds.bbci.co.uk/news/technology/rss.xml",
  "https://news.ycombinator.com/rss",
  "https://github.blog/changelog/feed/",
  "https://blog.cloudflare.com/rss/",
  "https://www.kernel.org/feeds/kdist.xml",
  "https://www.lemonde.fr/rss/une.xml",
  "https://www.tagesschau.de/xml/rss2/",
  "https://www3.nhk.or.jp/rss/news/cat0.xml",
  "https://www.heise.de/rss/heise-atom.xml",
  "https://www.rfc-editor.org/rfcrss.xml",
  "https://www.raspberrypi.com/news/feed/",
  "https://www.djangoproject.com/rss/weblog/",
  "https://go.dev/blog/feed.atom",
  "https://feeds.twit.tv/twit.xml",
  "https://feeds.npr.org/510289/podcast.xml",
  "https://www.freebsd.org/news/feed.xml",
  "https://hnrss.org/frontpage",
  "https://planet.gnome.org/rss20.xml"
];
const path = (i: number) => "/feeds/" + i;
if (process.env.RSS_STAGE === "fetch") {
  for (const [i, url] of feeds.entries()) {
    console.log("Fetching", url);
    const response = await fetch(url, { signal: AbortSignal.timeout(20000) }).catch(error => {
      if (error.name !== "TimeoutError") throw error;
      console.warn("Retrying after timeout", url);
      return fetch(url, { signal: AbortSignal.timeout(45000) });
    });
    assert(response.ok, url + " HTTP " + response.status);
    const file = Bun.file(path(i)).writer();
    let size = 0;
    for await (const chunk of response.body!) {
      size += chunk.length;
      assert(size <= 16 * 1024 * 1024, url + " exceeds 16 MiB");
      file.write(chunk);
    }
    await file.end();
    assert(size, url);
    console.log(url, size, "bytes");
  }
  process.exit(0);
}

assert.equal(process.env.RSS_STAGE, "replay");
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch(request) {
    const key = new URL(request.url).pathname.slice(1);
    if (!/^\d+$/.test(key) || Number(key) >= feeds.length) return new Response("", { status: 404 });
    return new Response(Bun.file(path(Number(key))), { headers: { "Content-Type": "application/xml" } });
  }
});
const rust = ["./target/release/agentio"];
const bun = ["bun", "../src/index.ts"];
const home = mkdtempSync("/tmp/rss-replay-");
const env = { ...process.env, TZ: "UTC", HOME: home, AGENTIO_HOME: home + "/config",
  NODE_ENV: "test", AGENTIO_NO_AUTO_UPDATE: "1", AGENTIO_PASSPHRASE: "disposable RSS snapshots" };

async function run(client: string[], args: string[]) {
  const proc = Bun.spawn([...client, ...args], { env, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 30000 });
  const [code, out, err] = await Promise.all([proc.exited, proc.stdout.text(), proc.stderr.text()]);
  return { code, out, err };
}

let succeeded = 0, categoryErrors = 0;
try {
  assert.equal((await run(rust, ["vault", "init", "--no-migrate"])).code, 0);
  for (const [i, url] of feeds.entries()) {
    async function compare(op: string, ...flags: string[]) {
      const args = ["rss", op, server.url.origin + "/" + i, ...flags];
      const expected = await run(bun, args);
      const actual = await run(rust, args);
      assert.deepEqual(actual, expected, url + " " + op);
      // GitHub Changelog publishes category objects with a domain attribute.
      if (op === "get" && url === "https://github.blog/changelog/feed/" &&
          actual.code === 1 && actual.err.trim() === "Error: No default value") {
        categoryErrors++;
      } else {
        assert.equal(actual.code, 0, url + " " + actual.err);
        succeeded++;
      }
      return actual.out;
    }
    assert.match(await compare("info"), /^Articles: [1-9]\d*$/m);
    const articles = await compare("articles", "--limit", "50");
    await compare("articles", "--since", "2026-12-01");
    const links = [...articles.matchAll(/^    Link: (https?:\/\/[^\r\n]+)$/gm)].slice(0, 2);
    assert.equal(links.length, 2, url);
    for (const [, link] of links) await compare("get", link);
    console.log(url, "matched");
  }
  console.log(feeds.length, "feeds,", succeeded, "successful comparisons,", categoryErrors, "matching category errors");
} finally {
  server.stop(true);
}
