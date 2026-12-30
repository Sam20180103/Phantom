import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  candidateTargetRefs,
  isIgnoredBuildArtifact,
  readValidatedEnv,
  shouldIgnoreProcAccessError,
} from "./room-preflight.mjs";

const cli = fileURLToPath(new URL("./room-preflight.mjs", import.meta.url));
const sandbox = mkdtempSync(join(tmpdir(), "room-preview-"));
const repo = join(sandbox, "repo");
const bareOrigin = join(sandbox, "origin.git");
const linked = join(sandbox, "linked");
const env = { HOME: sandbox, PATH: process.env.PATH, GIT_CONFIG_NOSYSTEM: "1" };
const git = (cwd, ...args) =>
  execFileSync("git", ["-c", "user.email=test@example.invalid", "-c", "user.name=pilot", ...args], {
    cwd,
    encoding: "utf8",
    env,
    stdio: ["ignore", "pipe", "pipe"],
  }).trimEnd();

function runRaw(args, { cwd = sandbox, extraEnv = {} } = {}) {
  return spawnSync(process.execPath, [cli, ...args], {
    cwd,
    env: { ...env, ...extraEnv },
    encoding: "utf8",
  });
}

try {
  // 1. Usage on stderr + strict JSON on stdout (exit 2) for --help and invalid arg counts.
  for (const badArgs of [[], ["--help"], ["-h"], [linked, "main"]]) {
    const res = runRaw(badArgs);
    assert.equal(res.status, 2, `expected exit 2 for ${JSON.stringify(badArgs)}`);
    assert.deepEqual(JSON.parse(res.stdout), {
      disposition: "retain",
      risks: ["evidence_unavailable"],
    });
    assert(res.stderr.includes("Usage:"), `expected usage on stderr for ${JSON.stringify(badArgs)}`);
  }

  // Pure unit locks for Linux /proc non-dumpable agent allowlist, ref parser, artifact classifier, and env allowlist.
  for (const comm of [
    "ssh-agent",
    "gpg-agent",
    "keyboxd",
    "scdaemon",
    "polkit-agent-he",
    "gnome-keyring-d",
  ]) {
    assert.equal(shouldIgnoreProcAccessError({ code: "EACCES" }, () => `${comm}\n`), true);
    assert.equal(shouldIgnoreProcAccessError({ code: "EPERM" }, () => comm), true);
    assert.equal(shouldIgnoreProcAccessError({ code: "EIO" }, () => comm), false);
  }
  assert.equal(shouldIgnoreProcAccessError({ code: "EACCES" }, () => "mystery-daemon\n"), false);
  assert.equal(shouldIgnoreProcAccessError({ code: "EPERM" }, () => "systemd\n"), false);
  assert.equal(
    shouldIgnoreProcAccessError({ code: "EACCES" }, () => {
      throw Object.assign(new Error("denied"), { code: "EACCES" });
    }),
    false,
  );
  assert.equal(shouldIgnoreProcAccessError({ code: "ENOENT" }, () => ""), true);
  assert.equal(shouldIgnoreProcAccessError({ code: "ESRCH" }, () => ""), true);

  assert.deepEqual(candidateTargetRefs("main"), ["refs/heads/main"]);
  assert.deepEqual(candidateTargetRefs("origin/feat/x"), [
    "refs/heads/origin/feat/x",
    "refs/remotes/origin/feat/x",
  ]);
  assert.deepEqual(candidateTargetRefs("refs/heads/feat/x"), ["refs/heads/feat/x"]);
  assert.deepEqual(candidateTargetRefs("refs/remotes/origin/feat/x"), [
    "refs/remotes/origin/feat/x",
  ]);
  for (const unsafe of [
    "",
    "--help",
    "-a",
    "main~1",
    "main^",
    "main@{0}",
    "main..dev",
    "HEAD:file",
    "refs/tags/v1",
    "refs/stash",
    "refs/remotes/origin",
    "feat/.hidden",
    "feat/name.lock",
  ]) {
    assert.deepEqual(candidateTargetRefs(unsafe), [], `unsafe ref should be rejected: ${unsafe}`);
  }

  for (const okPath of [
    "node_modules/",
    "dist/",
    "target/",
    ".vite/",
    ".turbo/",
    "packages/ui/node_modules/",
    "src-tauri/target/",
  ]) {
    assert.equal(isIgnoredBuildArtifact(okPath), true, `expected build artifact: ${okPath}`);
  }
  for (const badPath of [".env", "dump.sql", "node_modules", "dist/.env", "my-dist/", "../dist/"]) {
    assert.equal(isIgnoredBuildArtifact(badPath), false, `expected blocking ignored: ${badPath}`);
  }

  assert.equal(readValidatedEnv({}, "PHANTOM_AGENT_QUOTA", new Set(["available", "unknown"])), "unknown");
  assert.equal(
    readValidatedEnv({ PHANTOM_AGENT_QUOTA: " Available " }, "PHANTOM_AGENT_QUOTA", new Set(["available", "unknown"])),
    "available",
  );
  assert.equal(
    readValidatedEnv({ PHANTOM_AGENT_QUOTA: "unlimited" }, "PHANTOM_AGENT_QUOTA", new Set(["available", "unknown"])),
    "unknown",
  );

  // Set up sandbox git repo + bare origin remote for remote-ref resolution checks.
  mkdirSync(repo);
  mkdirSync(bareOrigin);
  git(bareOrigin, "init", "--bare");
  git(repo, "init", "-b", "main");
  writeFileSync(
    join(repo, ".gitignore"),
    [".env", "*.log", "node_modules/", "dist/", "target/", ".vite/", ".turbo/"].join("\n") + "\n",
  );
  mkdirSync(join(repo, "docs/prototypes"), { recursive: true });
  mkdirSync(join(repo, "docs/contracts"), { recursive: true });
  const prototype = "docs/prototypes/room-v2-prototype.html";
  const blockerSpec = "docs/contracts/room-v2-blocker-fixes-spec.md";
  writeFileSync(join(repo, prototype), "v1\n");
  writeFileSync(join(repo, blockerSpec), "spec v1\n");
  git(repo, "add", ".");
  git(repo, "commit", "-m", "base");
  const base = git(repo, "rev-parse", "HEAD");
  git(repo, "remote", "add", "origin", bareOrigin);
  git(repo, "push", "origin", "main");
  git(repo, "push", "origin", "HEAD:refs/heads/feat/remote-only");
  git(repo, "fetch", "origin");
  git(repo, "branch", "feat/local-branch", base);
  git(repo, "tag", "v1.0", base);
  git(repo, "worktree", "add", "--detach", linked, base);

  const check = (tree, expectedRisk, branch = "main", cwd = sandbox, extraEnv = {}) => {
    const result = runRaw([tree, branch, base], { cwd, extraEnv });
    const body = JSON.parse(result.stdout);
    if (expectedRisk) assert(body.risks.includes(expectedRisk), result.stdout);
    assert.equal(body.disposition, body.risks.length ? "retain" : "manual_review");
    assert.equal(
      result.status,
      body.risks.includes("evidence_unavailable") ? 2 : Number(Boolean(body.risks.length)),
    );
    return body;
  };

  check(repo, "main_worktree");
  check(linked, "evidence_unavailable", "missing");
  const helpInBranch = runRaw([linked, "--help", base]);
  assert.equal(helpInBranch.status, 2);
  assert.deepEqual(JSON.parse(helpInBranch.stdout), {
    disposition: "retain",
    risks: ["evidence_unavailable"],
  });
  assert(helpInBranch.stderr.includes("Usage:"));

  // 2. Safe branch/ref resolution across local, origin/<branch>, refs/heads/..., refs/remotes/... and rejection of arbitrary rev syntax.
  const localRef = check(linked, null, "feat/local-branch");
  assert.equal(localRef.targetRef, "refs/heads/feat/local-branch");
  assert.equal(localRef.target, base);

  const explicitHeadRef = check(linked, null, "refs/heads/feat/local-branch");
  assert.equal(explicitHeadRef.targetRef, "refs/heads/feat/local-branch");

  const remoteShort = check(linked, null, "origin/feat/remote-only");
  assert.equal(remoteShort.targetRef, "refs/remotes/origin/feat/remote-only");
  assert.equal(remoteShort.target, base);

  const remoteFull = check(linked, null, "refs/remotes/origin/feat/remote-only");
  assert.equal(remoteFull.targetRef, "refs/remotes/origin/feat/remote-only");

  for (const invalidRev of ["HEAD", "main~0", "main^0", "refs/tags/v1.0", base, "origin"]) {
    check(linked, "evidence_unavailable", invalidRev);
  }

  const index = git(linked, "rev-parse", "--git-path", "index");
  const before = readFileSync(index);
  const clean = check(linked);
  assert.equal(clean.resources.source, "node:os");
  assert(Number.isFinite(Date.parse(clean.resources.sampledAt)));
  assert(clean.resources.availableParallelism > 0);
  assert.equal(clean.resources.agentQuota, "unknown");
  assert.equal(clean.resources.agentState, "unknown");
  assert.deepEqual(clean.ignoredBuildArtifacts, []);
  assert(clean.risks.every((r) => r === "process_visibility_unknown"));
  assert.deepEqual(readFileSync(index), before);

  // 5. Validated PHANTOM_AGENT_QUOTA / PHANTOM_AGENT_STATE env vars (allowlist + fallback to unknown).
  const withValidEnv = check(linked, null, "main", sandbox, {
    PHANTOM_AGENT_QUOTA: "available",
    PHANTOM_AGENT_STATE: "waiting_confirmation",
  });
  assert.equal(withValidEnv.resources.agentQuota, "available");
  assert.equal(withValidEnv.resources.agentState, "waiting_confirmation");

  const withInvalidEnv = check(linked, null, "main", sandbox, {
    PHANTOM_AGENT_QUOTA: "99%",
    PHANTOM_AGENT_STATE: "arbitrary_state",
  });
  assert.equal(withInvalidEnv.resources.agentQuota, "unknown");
  assert.equal(withInvalidEnv.resources.agentState, "unknown");

  // 3. Standard ignored build artifacts go to non-blocking ignoredBuildArtifacts; unexpected ignored files still block.
  for (const dir of [
    "node_modules/pkg",
    "dist",
    "target/debug",
    ".vite/deps",
    ".turbo",
    "packages/ui/node_modules/dep",
    "src-tauri/target/debug",
  ]) {
    mkdirSync(join(linked, dir), { recursive: true });
    writeFileSync(join(linked, dir, "artifact.txt"), "build");
  }
  const withArtifacts = check(linked);
  assert(!withArtifacts.risks.includes("ignored"), JSON.stringify(withArtifacts));
  assert.deepEqual(withArtifacts.ignoredBuildArtifacts, [
    ".turbo/",
    ".vite/",
    "dist/",
    "node_modules/",
    "packages/ui/node_modules/",
    "src-tauri/target/",
    "target/",
  ]);
  writeFileSync(join(linked, "unexpected.log"), "secret-log");
  const withUnexpectedIgnored = check(linked, "ignored");
  assert(!withUnexpectedIgnored.ignoredBuildArtifacts.includes("unexpected.log"));
  rmSync(join(linked, "unexpected.log"));
  for (const top of ["node_modules", "dist", "target", ".vite", ".turbo", "packages", "src-tauri"]) {
    rmSync(join(linked, top), { recursive: true, force: true });
  }

  // 4. Linux processRisk: running inside the worktree does not self-flag; another live process in the worktree does.
  if (process.platform === "linux") {
    const selfInside = check(linked, null, "main", linked);
    assert(!selfInside.risks.includes("process_in_use"), JSON.stringify(selfInside));

    const holder = spawn(process.execPath, ["-e", "process.stdout.write('ready'); setInterval(() => {}, 10000);"], {
      cwd: linked,
      stdio: ["ignore", "pipe", "ignore"],
    });
    try {
      await new Promise((resolve, reject) => {
        holder.once("error", reject);
        holder.stdout.once("data", resolve);
      });
      check(linked, "process_in_use", "main", sandbox);
    } finally {
      holder.kill("SIGKILL");
      await new Promise((resolve) => holder.once("exit", resolve));
    }
  }

  git(linked, "config", "status.showUntrackedFiles", "no");
  writeFileSync(join(linked, "hidden"), "private");
  check(linked, "untracked");
  rmSync(join(linked, "hidden"));
  for (const flag of ["assume-unchanged", "skip-worktree"]) {
    git(linked, "update-index", "--" + flag, prototype);
    check(linked, "incomplete_index_visibility");
    git(linked, "update-index", "--no-" + flag, prototype);
  }

  // 6. Blocker-fixes spec context registration -> reviewTasks [RV2-02, RV2-05, RV2-06].
  const specTree = join(sandbox, "spec-tree");
  git(repo, "worktree", "add", "--detach", specTree, base);
  writeFileSync(join(specTree, blockerSpec), "spec v2\n");
  git(specTree, "commit", "-am", "update blocker spec");
  const specChanged = check(specTree, "context_changed");
  assert.deepEqual(specChanged.changed, [blockerSpec]);
  assert.deepEqual(specChanged.reviewTasks, ["RV2-02", "RV2-05", "RV2-06"]);

  // Replay a patch on a detached checkout, then verify the isolated result.
  const patch = join(sandbox, "prototype.patch");
  writeFileSync(join(repo, prototype), "v2\n");
  writeFileSync(patch, git(repo, "diff", "--", prototype) + "\n");
  git(linked, "apply", "--check", patch);
  git(linked, "apply", patch);
  assert.equal(readFileSync(join(linked, prototype), "utf8"), "v2\n");
  check(linked, "modified");
  git(linked, "commit", "-am", "prototype");
  const changed = check(linked, "unmerged");
  assert.deepEqual(changed.changed, [prototype]);
  assert.deepEqual(changed.contextChanges, [
    {
      path: prototype,
      baseline: git(repo, "rev-parse", base + ":" + prototype),
      head: git(linked, "rev-parse", "HEAD:" + prototype),
      target: git(repo, "rev-parse", "main:" + prototype),
    },
  ]);
  assert(changed.risks.includes("context_changed"));
  assert.deepEqual(clean.contextChanges, []);
  assert.deepEqual(changed.reviewTasks, ["RV2-01", "RV2-03-UI", "RV2-04", "RV2-06"]);
  git(repo, "rm", "--cached", prototype);
  git(repo, "commit", "-m", "remove obsolete prototype");
  git(repo, "worktree", "add", "--detach", join(sandbox, "unchanged"), base);
  const obsolete = check(join(sandbox, "unchanged"), "context_changed");
  assert.equal(obsolete.contextChanges[0].target, null);
  assert.equal(obsolete.contextChanges[0].head, obsolete.contextChanges[0].baseline);
  assert.deepEqual(obsolete.reviewTasks, changed.reviewTasks);
  writeFileSync(join(linked, ".env"), "sensitive-local-data");
  writeFileSync(join(linked, "extra"), "local");
  git(repo, "worktree", "lock", linked);
  writeFileSync(index + ".lock", "reserved");
  const blocked = check(linked, "worktree_locked");
  for (const reason of ["ignored", "untracked", "git_operation"]) {
    assert(blocked.risks.includes(reason));
  }
  assert(!JSON.stringify(blocked).includes("sensitive-local-data"));
  assert.equal(readFileSync(index + ".lock", "utf8"), "reserved");
  assert.equal(readFileSync(join(linked, ".env"), "utf8"), "sensitive-local-data");
  console.log("Room preview checks passed");
} finally {
  rmSync(sandbox, { recursive: true, force: true });
}
