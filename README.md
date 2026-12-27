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

Installing `pi-kids` automatically installs [`pi-rust`](https://pi-rust.com) if `pi` is not already present.

**Option A — Prebuilt one-liner via GitHub Releases (no Rust required; installs both `pi-kids` and `pi-rust`):**
- **Windows (PowerShell):**
  ```powershell
  irm https://github.com/dougcooper/pi-kids/releases/latest/download/install.ps1 | iex
  ```
- **macOS / Linux:**
  ```bash
  curl -fsSL https://github.com/dougcooper/pi-kids/releases/latest/download/install.sh | sh
  ```

**Option B — Pure `cargo install` (anywhere Rust is installed):**
```bash
cargo install --git https://github.com/dougcooper/pi-kids
pi-kids setup
```
`pi-kids setup` (and first launch of `pi-kids`) automatically installs `pi-rust` if it isn't already installed.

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

## Model, Custom API Endpoints & Auth Configuration

`pi-kids` keeps your son's Pi configuration completely separate from your own `~/.pi/agent`:
- **Built-in providers**: Run `pi-kids setup` (interactive `inquire` wizard with arrow-key navigation and masked password input) and pick Anthropic, Google Gemini, OpenAI, or OpenRouter. By default, API keys are stored in your **OS Keychain** (Windows Credential Manager / macOS Keychain / Linux Secret Service) via `pi-kids secret` with zero plaintext secrets written to `auth.json` or `models.json`.
- **Custom API endpoints (Omarchy local AI, Ollama, LM Studio, LiteLLM, OpenAI/Anthropic/Gemini-compatible proxies)**: Run `pi-kids setup` and choose **`Custom API endpoint`**. For OpenAI-compatible endpoints, `pi-kids` automatically queries `GET <baseUrl>/models` and opens a searchable multi-select checklist, stores the key in your OS Keychain (or `$ENV_VAR`), writes `<data_dir>/agent/models.json`, and sets that model as the default. You can also inspect models anytime with:
  ```bash
  pi-kids models --base-url https://your-endpoint/v1 --api-key '$MY_API_KEY'
  pi-kids models --refresh
  ```

---

## Safe Local CLI Tools (`[cli_tools.*]`)

Instead of enabling a general shell (`bash` / `powershell`), parents can allowlist specific local CLI tools (such as `selene`, `stylua`, `rojo`, or `godot`) inside any profile TOML:

```toml
[cli_tools.selene]
enabled = true
description = "Run the Selene Luau linter inside the sandbox workspace"
command = "selene"
fixed_args = []
allowed_args_regex = ['^[A-Za-z0-9_./-]+$']
denied_args_regex = ['^--config']
timeout_seconds = 30
allow_outside_sandbox = false
```

`pi-kids` exposes each enabled entry through its built-in `cli_tools` MCP server (`run_<name>`) with **no shell (`sh -c` / `cmd.exe /c`)**, fixed sandbox `cwd`, sanitized environment, path-escape blocking, timeouts, and full audit logging in `pi-kids logs --server cli_tools`.
- **Default AI model**: Format is `<provider>/<model>` (for example `anthropic/claude-sonnet-4-5`, `google/gemini-2.5-pro`, or `custom/qwen2.5-coder:14b`). You can change it in your profile TOML under `[pi]` or switch interactively inside Pi with `/model`:
  ```toml
  [pi]
  model = "anthropic/claude-sonnet-4-5"
  models = ["anthropic/claude-sonnet-4-5", "anthropic/claude-haiku-4-5"]
  thinking = "medium"
  ```

---

## Managing Profiles & Selecting the Default

`pi-kids` ships with two built-in profiles (`roblox` as the initial default, and `sandbox` for local file-based games) and a built-in `profile` command:

```bash
# List all profiles (* marks the current default)
pi-kids profile list

# Switch the default profile (used when running plain `pi-kids`)
pi-kids profile use sandbox
pi-kids profile use roblox

# Create a new editable custom profile (e.g. for Godot or Unity)
pi-kids profile add godot --from sandbox --set-default

# Show the exact TOML file path for the active (or named) profile
pi-kids profile path
pi-kids profile path godot

# Launch a specific profile once without changing the default
pi-kids --profile sandbox
```

To connect another MCP engine (like Godot or Unity), create a profile with `pi-kids profile add godot` and add a `[mcp_servers.<name>]` block to the generated TOML file:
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
