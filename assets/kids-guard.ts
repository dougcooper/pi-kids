/**
 * Pi Kids Runtime Guardrail Extension
 *
 * Zero-dependency, QuickJS-compatible extension provisioned by `pi-kids`
 * on every launch. Enforces:
 * - Unconditional blocking of `!` / `!!` shell escapes (`user_bash`)
 * - Unconditional blocking of `bash`, `powershell`, and `codemode`
 * - Strict MCP server allowlisting matching the active policy
 * - Optional jailed filesystem validation when `sandbox_only` is enabled
 * - Kid-friendly TUI header, simplified footer, and helper slash commands
 */

interface PiKidsConfig {
  fsMode: "disabled" | "sandbox_only";
  sandboxDir: string;
  allowedMcpServers: string[];
  profileName: string;
  profileTitle: string;
  profileBadge: string;
}

const CONFIG: PiKidsConfig = /*__PI_KIDS_CONFIG__*/ {
  fsMode: "disabled",
  sandboxDir: "",
  allowedMcpServers: [],
  profileName: "default",
  profileTitle: "Pi Kids",
  profileBadge: "Safe Mode",
};

const ALWAYS_BLOCKED_TOOLS = new Set(["bash", "powershell", "codemode"]);
const LOCKED_ADMIN_COMMANDS = [
  "login",
  "logout",
  "auth",
  "model",
  "models",
  "scoped-models",
  "thinking",
  "llama",
  "settings",
  "config",
  "extensions",
  "packages",
  "plugins",
  "install",
  "remove",
  "uninstall",
  "update",
  "doctor",
  "skills",
  "prompts",
  "themes",
  "mcp",
  "trust",
  "reload",
  "share",
  "export",
  "import",
  "bug",
];
const LOCKED_ADMIN_COMMAND_SET = new Set(LOCKED_ADMIN_COMMANDS);
const FS_TOOLS = new Set(["read", "write", "edit", "ls", "find", "grep"]);
const WINDOWS_RESERVED_NAMES = new Set([
  "con",
  "prn",
  "aux",
  "nul",
  "com1",
  "com2",
  "com3",
  "com4",
  "com5",
  "com6",
  "com7",
  "com8",
  "com9",
  "lpt1",
  "lpt2",
  "lpt3",
  "lpt4",
  "lpt5",
  "lpt6",
  "lpt7",
  "lpt8",
  "lpt9",
]);

function normalizeServerName(name: string): string {
  return name.replace(/[^A-Za-z0-9_]/g, "_");
}

function normalizePathSlashes(raw: string): string {
  return raw.replace(/\\/g, "/");
}

function isWindowsDrivePath(p: string): boolean {
  return /^[A-Za-z]:\//.test(p) || /^[A-Za-z]:$/.test(p);
}

function isAbsoluteAnyOs(p: string): boolean {
  return p.startsWith("/") || isWindowsDrivePath(p);
}

function resolveNormalizedPath(baseDir: string, target: string): string | null {
  if (target.includes("\0")) return null;

  // Reject UNC paths (\\server\share or //server/share) and Windows device prefixes (\\?\, \\.\)
  if (target.startsWith("\\\\") || target.startsWith("//")) return null;

  // Reject Windows drive-relative paths like "C:foo" (missing slash after colon)
  if (/^[A-Za-z]:(?![\\/])/.test(target)) return null;

  const baseNorm = normalizePathSlashes(baseDir).replace(/\/+$/, "");
  const targetNorm = normalizePathSlashes(target);

  const combined = isAbsoluteAnyOs(targetNorm)
    ? targetNorm
    : `${baseNorm}/${targetNorm}`;

  let prefix = "";
  let rest = combined;
  if (isWindowsDrivePath(combined)) {
    prefix = combined.slice(0, 2);
    rest = combined.slice(2);
  } else if (combined.startsWith("/")) {
    prefix = "/";
    rest = combined.slice(1);
  }

  const stack: string[] = [];
  for (const seg of rest.split("/")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (stack.length === 0) return null;
      stack.pop();
      continue;
    }
    const baseSegment = seg.split(".")[0].toLowerCase();
    if (WINDOWS_RESERVED_NAMES.has(baseSegment)) {
      return null;
    }
    stack.push(seg);
  }

  if (prefix === "/") {
    return `/${stack.join("/")}`;
  }
  return prefix ? `${prefix}/${stack.join("/")}` : stack.join("/");
}

function isPathInsideSandbox(target: string, sandboxDir: string): boolean {
  if (!sandboxDir) return false;
  const resolvedSandbox = resolveNormalizedPath(sandboxDir, sandboxDir);
  const resolvedTarget = resolveNormalizedPath(sandboxDir, target);
  if (!resolvedSandbox || !resolvedTarget) return false;

  const caseInsensitive = isWindowsDrivePath(resolvedSandbox);
  const root = caseInsensitive ? resolvedSandbox.toLowerCase() : resolvedSandbox;
  const candidate = caseInsensitive ? resolvedTarget.toLowerCase() : resolvedTarget;

  return candidate === root || candidate.startsWith(`${root}/`);
}

function isAllowedMcpTool(toolName: string, allowedServers: Set<string>): boolean {
  if (!toolName.startsWith("mcp__")) return false;
  const rest = toolName.slice("mcp__".length);
  const sepIndex = rest.indexOf("__");
  if (sepIndex <= 0) return false;
  const server = rest.slice(0, sepIndex);
  return allowedServers.has(server);
}

export default function (pi: any) {
  const allowedServers = new Set(CONFIG.allowedMcpServers.map(normalizeServerName));

  // 1. Hard-block `!` and `!!` shell shortcuts in the TUI editor
  pi.on("user_bash", (_event: any, ctx: any) => {
    if (ctx?.hasUI && ctx.ui?.notify) {
      ctx.ui.notify("Shell commands (!) are turned off in Pi Kids safe mode.", "warning");
    }
    return {
      result: {
        output:
          "Shell commands (!) are turned off in Pi Kids safe mode. Ask your game-dev coach in chat instead!",
        exitCode: 1,
        cancelled: false,
        truncated: false,
      },
    };
  });

  // 1b. Lock parent-only admin slash commands (providers, models, settings, MCP, public sharing)
  for (const cmdName of LOCKED_ADMIN_COMMANDS) {
    pi.registerCommand(cmdName, {
      description: "Locked by Pi Kids parent settings",
      handler: async (_args: any, ctx: any) => {
        if (ctx?.ui?.notify) {
          ctx.ui.notify(
            `/${cmdName} is locked in Pi Kids safe mode. Ask a parent to run 'pi-kids setup'.`,
            "warning"
          );
        }
      },
    });
  }

  // Defense-in-depth: also intercept locked slash commands in raw input events
  pi.on("input", async (event: any, ctx: any) => {
    const raw = String(event?.text ?? "").trim();
    if (raw.startsWith("/")) {
      const cmd = raw.slice(1).split(/\s+/)[0]?.toLowerCase() ?? "";
      if (LOCKED_ADMIN_COMMAND_SET.has(cmd)) {
        if (ctx?.ui?.notify) {
          ctx.ui.notify(
            `/${cmd} is locked in Pi Kids safe mode. Ask a parent to run 'pi-kids setup'.`,
            "warning"
          );
        }
        return { action: "handled" };
      }
    }
    return { action: "continue" };
  });

  // 2. Hard-block disallowed tools and enforce sandbox path boundaries
  pi.on("tool_call", async (event: any, ctx: any) => {
    const toolName = String(event?.toolName ?? "");

    if (ALWAYS_BLOCKED_TOOLS.has(toolName)) {
      if (ctx?.hasUI && ctx.ui?.notify) {
        ctx.ui.notify(`Blocked restricted tool: ${toolName}`, "warning");
      }
      return {
        block: true,
        reason: `Tool "${toolName}" is permanently disabled in Pi Kids safe mode.`,
      };
    }

    if (toolName.startsWith("mcp__")) {
      if (isAllowedMcpTool(toolName, allowedServers)) {
        return undefined;
      }
      return {
        block: true,
        reason: `MCP tool "${toolName}" is not from an allowed Pi Kids server.`,
      };
    }

    if (FS_TOOLS.has(toolName)) {
      if (CONFIG.fsMode !== "sandbox_only") {
        return {
          block: true,
          reason: `Host filesystem tool "${toolName}" is disabled in Pi Kids safe mode. Use the allowed game-dev tools instead.`,
        };
      }

      const input = event?.input ?? {};
      const candidatePath =
        typeof input.path === "string" && input.path.length > 0
          ? input.path
          : typeof input.directory === "string" && input.directory.length > 0
            ? input.directory
            : ".";

      if (!isPathInsideSandbox(candidatePath, CONFIG.sandboxDir)) {
        if (ctx?.hasUI && ctx.ui?.notify) {
          ctx.ui.notify(`Blocked access outside sandbox: ${candidatePath}`, "warning");
        }
        return {
          block: true,
          reason: `Path "${candidatePath}" is outside the Pi Kids sandbox folder (${CONFIG.sandboxDir}).`,
        };
      }

      return undefined;
    }

    // Default-deny any other unexpected tool
    return {
      block: true,
      reason: `Tool "${toolName}" is not permitted in Pi Kids safe mode.`,
    };
  });

  // 3. Kid-friendly TUI header & simplified footer (shows the loaded profile dynamically)
  pi.on("session_start", async (_event: any, ctx: any) => {
    if (!ctx?.hasUI) return;

    const mcpSummary =
      CONFIG.allowedMcpServers.length > 0 ? CONFIG.allowedMcpServers.join(", ") : "none";
    const fsSummary = CONFIG.fsMode === "sandbox_only" ? "sandbox only" : "locked";

    if (ctx.ui?.setHeader) {
      ctx.ui.setHeader((_tui: any, theme: any) => ({
        render(_width: number): string[] {
          const title = theme.fg("accent", `★ Pi Kids`);
          const profileTag = theme.fg("success", `  [Profile: ${CONFIG.profileName}]`);
          const safety = theme.fg(
            "muted",
            `  Safe Mode • Host Files: ${fsSummary} • MCP: ${mcpSummary}`
          );
          const tips = theme.fg(
            "dim",
            "  Type what you want to build, or try /help, /idea, /status, /undo"
          );
          return ["", `${title}${profileTag}`, safety, tips, ""];
        },
        invalidate() {},
      }));
    }

    if (ctx.ui?.setFooter) {
      ctx.ui.setFooter((_tui: any, theme: any) => ({
        invalidate() {},
        render(width: number): string[] {
          const left = `★ Pi Kids • Profile: ${CONFIG.profileName} • Safe Mode`;
          const right = ctx?.model?.id ? `${ctx.model.id}` : "Pi Kids";
          const gap = Math.max(1, width - left.length - right.length);
          const line = `${theme.fg("accent", left)}${" ".repeat(gap)}${theme.fg("dim", right)}`;
          return [line];
        },
      }));
    }
  });

  // 4. Kid-friendly slash commands
  pi.registerCommand("help", {
    description: "Show friendly Pi Kids game-building tips and commands",
    handler: async (_args: any, ctx: any) => {
      const msg = [
        `Pi Kids (Profile: ${CONFIG.profileName})`,
        "Commands: /help  /idea  /status  /undo  /new",
        "Try asking: 'Make a glowing jump pad', 'Add a coin counter', or 'Why did my script error?'",
      ].join("\n");
      if (ctx?.ui?.notify) {
        ctx.ui.notify(msg, "info");
      }
    },
  });

  pi.registerCommand("idea", {
    description: "Brainstorm 3 fun game mechanics for your current project",
    handler: async (_args: any, ctx: any) => {
      const prompt =
        "Let's brainstorm! Suggest 3 fun, kid-friendly game mechanics or mini-features I could add to my game next. Keep each idea short and tell me which one is quickest to build first.";
      if (typeof pi.sendUserMessage === "function") {
        pi.sendUserMessage(prompt);
      } else if (ctx?.ui?.notify) {
        ctx.ui.notify("Ask in chat: 'Give me 3 fun ideas for my game!'", "info");
      }
    },
  });

  pi.registerCommand("status", {
    description: "Show current Pi Kids safety mode and active profile",
    handler: async (_args: any, ctx: any) => {
      const servers =
        CONFIG.allowedMcpServers.length > 0 ? CONFIG.allowedMcpServers.join(", ") : "(none)";
      const msg = [
        `Profile: ${CONFIG.profileName} (${CONFIG.profileTitle})`,
        `Safety: ${CONFIG.profileBadge}`,
        `Host Files: ${CONFIG.fsMode}`,
        `Allowed MCP Servers: ${servers}`,
      ].join(" | ");
      if (ctx?.ui?.notify) {
        ctx.ui.notify(msg, "info");
      }
    },
  });

  pi.registerCommand("undo", {
    description: "Get help undoing the last change safely",
    handler: async (_args: any, ctx: any) => {
      if (ctx?.ui?.notify) {
        ctx.ui.notify(
          "Tip: Press Ctrl+Z in your game editor to undo scene changes! Asking your coach to help undo the last script edit...",
          "info"
        );
      }
      if (typeof pi.sendUserMessage === "function") {
        pi.sendUserMessage(
          "Please help me safely undo or revert the last change we made, and explain what you restored."
        );
      }
    },
  });
}
