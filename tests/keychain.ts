// Feed the reference implementation synthetic security(1) replies. The
// Rust test replays them and checks argv, stdin and fallback file contents.
import { strict as assert } from "node:assert";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { keychainWithFileFallback, macKeychain } from "../../src/vault/keychain";
import { fileProvider } from "../../src/vault/passphrase";

assert(existsSync("/.dockerenv"));
const home = process.env.AGENTIO_HOME!;
assert(home.startsWith("/tmp/"));
const path = home + "/vault.passphrase";
const phrase = 'test "quotes" \\ slash é 🔑\nline two';
const encoded = "b64:" + Buffer.from(phrase).toString("base64") + "\n";
for (const [action, item, status, writeStatus] of [
  ["get", encoded, 0, 0],
  ["get", "b64:\n", 0, 0],
  ["get", "foreign item\n", 0, 0],
  ["get", "", 36, 0],
  ["get", "", 44, 0],
  ["get", "", 44, 36],
  ["set", "", 0, 0],
  ["set", "", 0, 36],
  ["delete", "", 0, 0],
  ["delete", "", 36, 0],
] as const) {
  writeFileSync(path, "fallback phrase\n", {mode: 0o600, flag: "wx"});
  let argv = "", input = "";
  const key = macKeychain(async (args, stdin) => {
    argv += args.join("\n") + "\n";
    input += stdin ?? "";
    return { exitCode: stdin ? writeStatus : status, stdout: item, stderr: "" };
  });
  const provider = keychainWithFileFallback(key, fileProvider());
  let result = null;
  if (action === "get") result = await provider.get("vault");
  else if (action === "set") await provider.set("vault", phrase);
  else await provider.delete("vault");
  const file = existsSync(path) ? readFileSync(path, "utf8") : null;
  rmSync(path, {force:true});
  console.log(JSON.stringify({action, phrase, item, status, writeStatus, argv, input, result, file}));
}
