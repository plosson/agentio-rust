// A simulated desktop opener. Only send requests to this test's local callback.
import assert from "node:assert/strict";
assert(await Bun.file("/.dockerenv").exists());
const auth = new URL(process.argv[2]);
assert.equal(auth.origin, "https://example.test");
const callback = new URL(auth.searchParams.get("redirect_uri")!);
assert(["localhost","127.0.0.1"].includes(callback.hostname));
callback.hostname = "127.0.0.1";
const state = auth.searchParams.get("state")!;
assert(state);
const noise = await fetch(new URL("/favicon.ico", callback));
assert.equal(noise.status, 404);
callback.searchParams.set("state",state);
callback.searchParams.set("code",process.env.AGENTIO_TOKEN ? "env-leaked" : "fixture+code");
const result = await fetch(callback);
assert.equal(result.status,200);
assert.match(await result.text(),/Authorization Successful/);
