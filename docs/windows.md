# Windows

The queue, agent hook and guard work independently. None needs an administrator account or starts a service.

## Before a command starts

Run `aheno setup codex` or `aheno setup claude` once from the location where you plan to keep aheno.exe. This changes the selected agent's user settings across projects. If you use a separate profile, set its environment variable first. The directory must already exist.

| Agent | Settings | PreToolUse matcher |
| --- | --- | --- |
| [Codex](https://developers.openai.com/codex/hooks/) | `%CODEX_HOME%\hooks.json`, normally `%USERPROFILE%\.codex\hooks.json` | Bash, including unified exec |
| [Claude Code](https://code.claude.com/docs/en/hooks) | `%CLAUDE_CONFIG_DIR%\settings.json`, normally `%USERPROFILE%\.claude\settings.json` | Bash or PowerShell |

Use a current client with command hooks enabled. Claude Code needs support for the executable and argument list form. Start a new session and review the command in `/hooks`. Codex can leave it inactive until you trust it.

The hook reads the shell command from standard input. It never runs it or answers permission prompts. For a recognized build or test such as `cargo test`, `dotnet build` or `npm run build`, it samples CPU over half a second. It waits while the PC is busy or the first manual queue slot is occupied, up to about 30 seconds. Light commands return immediately. The agent decides whether to proceed.

This is a check before launch. Two agents can pass together. For a strict concurrency limit, wrap each command in `aheno run` with the same slot count. Aliases, scripts and complex shell syntax can hide heavy work from the hook.

To disconnect, run `aheno uninstall codex` or `aheno uninstall claude` from the same path before moving the executable. This removes the matching hook and leaves the agent installed.

## While a command runs

Start the session through aheno. For example, in PowerShell:

```powershell
aheno guard claude.exe
# Or, for an npm installation of Codex
aheno guard codex.cmd
```

The guard puts itself and its new children into a private [Windows job](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects). It samples every half second. At 90% CPU or 90% physical memory use it limits the job to 50% of the available CPU budget. It releases the cap after five seconds of relief. CPU pressure clears below 75% and memory pressure clears below 85%. These are initial thresholds. The cap applies to the whole session including the agent, and is relative to any parent job's budget.

The guard waits for the direct child and clears its cap on normal exit. It leaves already running programs alone. If you forcibly terminate the wrapper, surviving children may keep the cap until they exit. A host that restricts nested jobs can prevent the guard from starting. If Windows rejects a rate change, aheno reports it and waits for the command to finish.

Memory pressure affects admission and CPU scheduling only. There is no RAM limit, process suspension, thermal control or login task. Use `aheno check` for a snapshot. On computers with multiple processor groups the CPU reading covers the calling group.
