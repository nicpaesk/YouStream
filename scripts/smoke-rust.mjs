// Check the actual archive using a clean directory, an unprivileged port
// and no Node modules, profiles, credentials or provider requests.
import { createServer } from "node:net";
import { once } from "node:events";
import { join, resolve } from "node:path";
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync, readFileSync, writeFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import assert from "node:assert/strict";
import test from "node:test";

test("clean archive, rootless start, profile, HTTPS links and shutdown", async (t) => {
  const cwd = mkdtempSync(resolve("target/smoke-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const archive = resolve("target/dist/youstream-linux-x86_64.tar.gz");
  execFileSync("tar", ["-xzf", archive], { cwd });
  const env = { PATH: "/usr/bin:/bin", HOME: cwd };
  execFileSync("./youstream", ["--init"], { cwd, env });
  const listener = createServer();
  listener.listen(0, "127.0.0.1");
  await once(listener, "listening");
  const port = listener.address().port;
  await new Promise((resolve) => listener.close(resolve));
  const file = join(cwd, ".env");
  writeFileSync(
    file,
    readFileSync(file, "utf8")
      .replace("PORT=17001", "PORT=" + port)
      .replace("http://127.0.0.1:17001", "https://youstream.example.box.ca"),
  );
  const child = spawn("./youstream", [], { cwd, env, stdio: "inherit" });
  try {
    const base = "http://127.0.0.1:" + port;
    let ok = false;
    for (let i = 0; i < 80; i++) {
      await sleep(40);
      try {
        ok = (await (await fetch(base + "/health")).json()).ok;
      } catch {}
      if (ok || child.exitCode !== null) break;
    }
    assert.ok(ok);
    const page = await (await fetch(base + "/configure")).text();
    assert.match(page, /https:\/\/youstream\.example\.box\.ca/);
    const result = await fetch(base + "/api/profile", {
      method: "POST",
      headers: { "content-type": "application/json", origin: "https://youstream.example.box.ca" },
      body: JSON.stringify({ password: "smoke-test-only", config: { youtubeKey: "mock_test" } }),
    });
    assert.equal(result.status, 201);
    assert.match(result.headers.get("set-cookie"), /Secure/);
    const link = new URL((await result.json()).installUrl);
    assert.equal(link.origin, "https://youstream.example.box.ca");
    const manifest = await (await fetch(base + link.pathname)).json();
    assert.equal(manifest.behaviorHints.configurationRequired, false);
    assert.equal(manifest.name, "YouStream");
    assert.ok(!JSON.stringify(manifest).includes("mock_test"));
  } finally {
    if (child.exitCode === null && child.signalCode === null) {
      child.kill("SIGTERM");
      const [code] = await once(child, "exit");
      assert.equal(code, 0);
    }
  }
});
