// RV2-06 local preview. No mutation, shell commands or task state updates.
import { execFileSync } from "node:child_process";
import {
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  statSync,
} from "node:fs";
import { availableParallelism, freemem } from "node:os";
import { join, sep } from "node:path";
import { fileURLToPath } from "node:url";

const USAGE =
  "Usage: node scripts/integration/room-preflight.mjs <worktree-dir> <branch-or-ref> <baseline-sha>\n" +
  "  <branch-or-ref>: local branch (main, feat/x), remote ref (origin/feat/x), or refs/heads/... | refs/remotes/...\n";

const all = ["01", "02", "03", "03-UI", "04", "05", "06"];
const contexts = new Map([
  ["docs/ROOM-V2-PILOT.md", all],
  ["docs/contracts/room-v2-contract.md", all],
  ["docs/contracts/room-v2-fixtures.json", ["01", "02", "03", "03-UI", "04", "05"]],
  ["docs/prototypes/room-v2-prototype.html", ["01", "03-UI", "04", "06"]],
  ["docs/room-and-client-setup.md", ["02", "03", "04", "05"]],
  ["docs/contracts/room-v2-engineering.md", ["06"]],
  ["docs/contracts/room-ui-polish-spec.md", ["03-UI", "06"]],
  ["docs/contracts/room-v2-blocker-fixes-spec.md", ["02", "05", "06"]],
  ["docs/architecture.md", ["05", "06"]],
]);

const IGNORED_BUILD_ARTIFACT_DIRS = new Set([
  "node_modules",
  "dist",
  "target",
  ".vite",
  ".turbo",
]);

const IGNORED_AGENT_COMMS = new Set([
  "ssh-agent",
  "gpg-agent",
  "keyboxd",
  "scdaemon",
  "polkit-agent-he",
  "gnome-keyring-d",
]);

const VALID_AGENT_QUOTAS = new Set(["available", "low", "exhausted", "unknown"]);
const VALID_AGENT_STATES = new Set([
  "online",
  "busy",
  "waiting_confirmation",
  "quota_exhausted",
  "offline",
  "unknown",
]);

function isSafeRefPath(ref) {
  if (typeof ref !== "string" || !ref) return false;
  if (
    ref.startsWith("-") ||
    ref.startsWith("/") ||
    ref.endsWith("/") ||
    ref.endsWith(".")
  ) {
    return false;
  }
  if (/[\x00-\x20\x7f~^:?*[\]\\]/.test(ref)) return false;
  if (ref.includes("..") || ref.includes("@{") || ref.includes("//") || ref === "@") {
    return false;
  }
  return ref
    .split("/")
    .every((seg) => seg.length > 0 && !seg.startsWith(".") && !seg.endsWith(".lock"));
}

export function candidateTargetRefs(branch) {
  if (!isSafeRefPath(branch)) return [];
  if (branch.startsWith("refs/heads/")) {
    const suffix = branch.slice("refs/heads/".length);
    return suffix ? [branch] : [];
  }
  if (branch.startsWith("refs/remotes/")) {
    const suffix = branch.slice("refs/remotes/".length);
    return suffix.includes("/") ? [branch] : [];
  }
  if (branch.startsWith("refs/")) return [];
  const candidates = [`refs/heads/${branch}`];
  if (branch.includes("/")) {
    candidates.push(`refs/remotes/${branch}`);
  }
  return candidates;
}

export function isIgnoredBuildArtifact(relPath) {
  if (typeof relPath !== "string" || !relPath.endsWith("/")) return false;
  const trimmed = relPath.slice(0, -1);
  if (!trimmed || trimmed.includes("\0")) return false;
  const segments = trimmed.split("/");
  if (segments.some((seg) => !seg || seg === "." || seg === "..")) return false;
  return IGNORED_BUILD_ARTIFACT_DIRS.has(segments[segments.length - 1]);
}

export function shouldIgnoreProcAccessError(error, readComm) {
  if (!error) return false;
  if (error.code === "ENOENT" || error.code === "ESRCH") return true;
  if (error.code === "EACCES" || error.code === "EPERM") {
    try {
      const comm = String(readComm() ?? "").trim();
      return IGNORED_AGENT_COMMS.has(comm);
    } catch {
      return false;
    }
  }
  return false;
}

export function readValidatedEnv(env, key, allowlist) {
  const raw = env?.[key];
  if (typeof raw !== "string") return "unknown";
  const normalized = raw.trim().toLowerCase();
  return allowlist.has(normalized) ? normalized : "unknown";
}

function resolveTargetRef(git, branch) {
  const candidates = candidateTargetRefs(branch);
  if (candidates.length === 0) throw Error("invalid_ref");
  for (const candidate of candidates) {
    try {
      const target = git("show-ref", "--verify", "--hash", "--", candidate);
      if (/^(?:[a-f\d]{40}|[a-f\d]{64})$/.test(target)) {
        return { targetRef: candidate, target };
      }
    } catch (error) {
      if (error.status !== 1 && error.status !== 128) throw error;
    }
  }
  throw Error("ref_not_found");
}

function processRisk(root) {
  if (process.platform !== "linux") return "process_visibility_unknown";
  const inside = (path) => path === root || path.startsWith(root + sep);
  const selfPid = String(process.pid);
  let unknown;
  for (const pid of readdirSync("/proc")) {
    if (!/^\d+$/.test(pid) || pid === selfPid) continue;
    const dir = `/proc/${pid}`;
    try {
      if (statSync(dir).uid !== process.getuid()) continue;
      for (const name of ["cwd", "exe"]) {
        try {
          if (inside(readlinkSync(join(dir, name)))) return "process_in_use";
        } catch (error) {
          if (error.code !== "ENOENT" && error.code !== "ESRCH") throw error;
        }
      }
      for (const fd of readdirSync(join(dir, "fd"))) {
        try {
          if (inside(readlinkSync(join(dir, "fd", fd)))) return "process_in_use";
        } catch (error) {
          if (error.code !== "ENOENT" && error.code !== "ESRCH") throw error;
        }
      }
    } catch (error) {
      if (!shouldIgnoreProcAccessError(error, () => readFileSync(join(dir, "comm"), "utf8"))) {
        unknown = "process_visibility_unknown";
      }
    }
  }
  return unknown;
}

export function preview(directory, branch, baseline, env = process.env) {
  if (!/^(?:[a-f\d]{40}|[a-f\d]{64})$/.test(baseline)) throw Error();
  const root = realpathSync(directory);
  const git = (...args) =>
    execFileSync(
      "git",
      ["--no-optional-locks", "--no-replace-objects", "-c", "core.fsmonitor=false", ...args],
      {
        cwd: root,
        env: { ...env, GIT_NO_LAZY_FETCH: "1", GIT_TERMINAL_PROMPT: "0" },
        encoding: "utf8",
        stdio: ["ignore", "pipe", "ignore"],
        timeout: 15000,
      },
    ).trimEnd();
  if (git("rev-parse", "--show-toplevel") !== root) throw Error();
  const { targetRef, target } = resolveTargetRef(git, branch);
  const head = git("rev-parse", "--verify", "HEAD^{commit}");
  git("merge-base", "--is-ancestor", baseline, head);

  const trees = git("worktree", "list", "--porcelain", "-z").split("\0\0");
  const index = trees.findIndex((t) => t.split("\0")[0] === `worktree ${root}`);
  if (index < 0) throw Error();
  const entry = trees[index].split("\0");
  const risks = [];
  if (!index) risks.push("main_worktree");
  if (entry.includes(`branch ${targetRef}`)) risks.push("target_worktree");
  if (entry.some((v) => /^locked(?: |$)/.test(v))) risks.push("worktree_locked");
  try {
    git("merge-base", "--is-ancestor", head, target);
  } catch (error) {
    if (error.status !== 1) throw error;
    risks.push("unmerged");
  }

  const gitDir = git("rev-parse", "--absolute-git-dir");
  const common = git("rev-parse", "--path-format=absolute", "--git-common-dir");
  const markers = [...readdirSync(gitDir), ...readdirSync(common)];
  if (
    markers.some((v) =>
      /\.lock$|^(MERGE_HEAD|REVERT_HEAD|CHERRY_PICK_HEAD|rebase-apply|rebase-merge|sequencer|BISECT_LOG)$/.test(
        v,
      ),
    )
  ) {
    risks.push("git_operation");
  }
  if (git("ls-files", "-v", "-z").split("\0").some((item) => /^[a-zS] /.test(item))) {
    risks.push("incomplete_index_visibility");
  }
  const status = git(
    "status",
    "--untracked-files=normal",
    "--porcelain=v1",
    "-z",
    "--no-renames",
    "--ignored=matching",
    "--ignore-submodules=none",
  ).split("\0");
  const ignoredBuildArtifacts = [];
  let hasUnexpectedIgnored = false;
  let hasUntracked = false;
  let hasModified = false;
  for (const item of status) {
    if (!item) continue;
    if (item.startsWith("!! ")) {
      const relPath = item.slice(3);
      if (isIgnoredBuildArtifact(relPath)) {
        ignoredBuildArtifacts.push(relPath);
      } else {
        hasUnexpectedIgnored = true;
      }
    } else if (item.startsWith("?? ")) {
      hasUntracked = true;
    } else {
      hasModified = true;
    }
  }
  ignoredBuildArtifacts.sort();
  if (hasUnexpectedIgnored) risks.push("ignored");
  if (hasUntracked) risks.push("untracked");
  if (hasModified) risks.push("modified");
  const busy = processRisk(root);
  if (busy) risks.push(busy);

  const versions = new Map();
  for (const tip of new Set([baseline, head, target])) {
    const files = new Map();
    for (const item of git("ls-tree", "-z", tip, "--", ...contexts.keys()).split("\0")) {
      if (!item) continue;
      const [meta, path] = item.split("\t");
      const [mode, type, hash] = meta.split(" ");
      if (type !== "blob" || !mode.startsWith("100")) throw Error();
      files.set(path, hash);
    }
    versions.set(tip, files);
  }
  const contextChanges = [...contexts.keys()]
    .sort()
    .map((path) => ({
      path,
      baseline: versions.get(baseline).get(path) ?? null,
      head: versions.get(head).get(path) ?? null,
      target: versions.get(target).get(path) ?? null,
    }))
    .filter((v) => v.head !== v.baseline || v.target !== v.baseline);
  const changed = contextChanges.map((v) => v.path);
  if (changed.length) risks.push("context_changed");
  const affected = new Set(changed.flatMap((path) => contexts.get(path)));
  if (
    git("rev-parse", "HEAD") !== head ||
    git("show-ref", "--verify", "--hash", "--", targetRef) !== target
  ) {
    risks.push("ref_changed");
  }
  return {
    baseline,
    head,
    targetRef,
    target,
    changed,
    contextChanges,
    ignoredBuildArtifacts,
    reviewTasks: [...affected].sort().map((id) => `RV2-${id}`),
    resources: {
      sampledAt: new Date().toISOString(),
      source: "node:os",
      availableParallelism: availableParallelism(),
      freeMemoryBytes: freemem(),
      agentQuota: readValidatedEnv(env, "PHANTOM_AGENT_QUOTA", VALID_AGENT_QUOTAS),
      agentState: readValidatedEnv(env, "PHANTOM_AGENT_STATE", VALID_AGENT_STATES),
    },
    risks,
    disposition: risks.length ? "retain" : "manual_review",
  };
}

function isDirectInvocation() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

if (isDirectInvocation()) {
  const userArgs = process.argv.slice(2);
  const wantsHelp = userArgs.includes("--help") || userArgs.includes("-h");
  if (wantsHelp || userArgs.length !== 3) {
    process.stderr.write(USAGE);
    console.log(JSON.stringify({ disposition: "retain", risks: ["evidence_unavailable"] }));
    process.exitCode = 2;
  } else {
    try {
      const report = preview(userArgs[0], userArgs[1], userArgs[2]);
      console.log(JSON.stringify(report));
      process.exitCode = report.risks.length ? 1 : 0;
    } catch {
      console.log(JSON.stringify({ disposition: "retain", risks: ["evidence_unavailable"] }));
      process.exitCode = 2;
    }
  }
}
