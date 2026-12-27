<img src="assets/icon.svg" width="64" height="64" alt="Pi Kids logo">

# pi-kids

A fast, cross-platform, profile-driven Rust harness and MCP safety proxy wrapping [`pi-rust`](https://github.com/yannelli/pi-rust) (and upstream `pi`) so kids can build games with AI under **hard multi-layer host OS lockdown**.

- **Cross-platform**: First-class support for **Windows**, **macOS**, and **Linux**.
- **Not hardcoded to Roblox (Roblox is the default preset)**: Ships with a ready-to-use `roblox` profile for Roblox Studio's built-in MCP server, plus a `sandbox` profile for local file-based games (HTML5/Canvas, Love2D, etc.). Adding Godot, Unity, or any other stdio MCP server is pure `policy.toml` configuration.
- **Defense-in-depth safety**:
  1. **Hardened Rust launcher**: Isolates Pi in a managed `--agent-dir` regenerated on every run, strips unrelated host environment secrets, disables project trust & context auto-loading, and disables shell & host filesystem tools by default.
  2. **Embedded QuickJS guardrail (`kids-guard.ts`)**: Unconditionally blocks `!`/`!!` (`user_bash`) shell shortcuts, blocks `bash`/`powershell`/`codemode`, enforces policy MCP server prefixes, jails optional sandbox file access, and adds a kid-friendly TUI header/footer and `/help`, `/idea`, `/status`, `/undo` commands.
  3. **Out-of-process Rust MCP safety proxy (`pi-kids mcp-proxy`)**: Filters dangerous tools from `tools/list` and `tools/call`, runs pluggable content guards (built-in Luau scanner + custom regex deny rules), enforces per-minute rate limits, and writes a parent-readable JSONL audit log.

---

## Install

### 1. Install `pi-rust` (the fast Rust Pi coding agent)
- **Windows (PowerShell):**
  ```powershell
  irm https://pi-rust.com/install.ps1 | iex
  ```
- **macOS / Linux:**
  ```bash
  curl -fsSL https://pi-rust.com/install.sh | sh
  # or: brew install yannelli/tap/pi
  ```

### 2. Install `pi-kids`

**Option A — Prebuilt binary via `cargo-dist` GitHub Releases (no Rust required):**
- **Windows (PowerShell):**
  ```powershell
  irm https://github.com/dougcooper/pi-kids/releases/latest/download/install.ps1 | iex
  ```
- **macOS / Linux:**
  ```bash
  curl -fsSL https://github.com/dougcooper/pi-kids/releases/latest/download/install.sh | sh
  ```

**Option B — Pure `cargo install` (anywhere Rust is installed; zero external runtime files):**
```bash
cargo install --path .
# or from GitHub:
cargo install --git https://github.com/dougcooper/pi-kids
```

---

## Quick Start (Default: Roblox Studio)

1. **Run the parent setup wizard:**
   ```bash
   pi-kids setup
   ```
   This creates `policy.toml` (defaulting to the `roblox` preset), lets you save an API key in the isolated managed `auth.json` (or use Pi's OAuth login / environment variables), picks a default model, and optionally creates a one-click launcher shortcut (Windows Terminal `.lnk`, macOS `.command`, or Linux `.desktop`).

2. **Enable Roblox Studio's built-in MCP server:**
   - Open **Roblox Studio** and open a place.
   - Open the **Assistant** panel → click **`…` (Settings)** → **Manage MCP Servers**.
   - Turn **ON** *Enable Studio as MCP server*.

3. **Verify everything with `doctor`:**
   ```bash
   pi-kids doctor
   ```
   `pi-kids` automatically finds `StudioMCP.exe` on Windows (parsing `mcp.bat` directly without `cmd.exe`, avoiding Windows spaces-in-username bugs) or `StudioMCP` inside `RobloxStudio.app` on macOS, and probes the live filtered tool list.

4. **Launch Pi Kids:**
   ```bash
   pi-kids
   ```

---

## Model & Auth Configuration

`pi-kids` keeps your son's Pi configuration completely separate from your own `~/.pi/agent`:
- **Managed auth**: `pi-kids setup` writes API keys to `<data_dir>/agent/auth.json` (preserved across launches). For OAuth subscriptions, run `pi --agent-dir "<data_dir>/agent" auth login <provider>`. For local models (Ollama / LM Studio / llama.cpp), place a standard Pi `models.json` in `<data_dir>/agent/models.json`.
- **Default model & cycling allowlist**: Set under `[pi]` in `policy.toml`:
  ```toml
  [pi]
  model = "anthropic/claude-sonnet-4-5"
  models = ["anthropic/claude-sonnet-4-5", "anthropic/claude-haiku-4-5"]
  thinking = "medium"
  ```

---

## Adding Other Game Engines or Sandbox Mode

Everything is driven by `policy.toml` (or custom files in `<data_dir>/profiles/<name>.toml` launched via `pi-kids --profile <name>`):

- **Local file-based games (HTML5 / Three.js / Love2D, no MCP):**
  ```bash
  pi-kids --profile sandbox
  ```
  Enables `read`, `write`, `edit`, `ls`, `find`, `grep` strictly jailed inside `PiKidsWorkspace` (still zero shell access).

- **Any other MCP engine (e.g. Godot or Unity):**
  Add a `[mcp_servers.<name>]` block to `policy.toml` (or `profiles/godot.toml`):
  ```toml
  [profile]
  name = "godot"
  title = "Pi Kids — Godot Builder"
  badge = "Safe Mode: Godot Only"
  system_prompt_preset = "general"

  [mcp_servers.godot]
  enabled = true
  command = "godot-mcp"
  args = ["--stdio"]
  allow_unknown_tools = false
  allowed_tools = ["list_scenes", "read_script", "write_script"]
  blocked_tools = ["delete_*"]
  custom_deny_patterns = ['OS\.execute\s*\(']
  ```

---

## Parent Controls & Audit Logs

- **View recent tool calls & blocked attempts:**
  ```bash
  pi-kids logs
  pi-kids logs --blocked-only
  pi-kids logs --server roblox_studio --days 14
  ```
- **Tamper-resistant admin policy override (optional):**
  Place a read-only `policy.toml` in the OS system override location and give your son a Standard (non-admin) user account:
  - **Windows:** `%PROGRAMDATA%\PiKids\policy.toml`
  - **macOS:** `/Library/Application Support/PiKids/policy.toml`
  - **Linux:** `/etc/pi-kids/policy.toml`
  When present, `pi-kids` loads the system policy ahead of the user-writable `policy.toml`.

---

## Development & Testing

```bash
cargo test --all-targets
pi-kids --dry-run
```
