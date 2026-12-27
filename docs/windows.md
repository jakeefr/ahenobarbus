# Windows setup and limits

Keep aheno.exe in a stable location. The login entry and agent hooks use its full path.
Remove them with `aheno uninstall` before moving it. This leaves the executable and logs in place.

## Choose what to enable

| Command | Effect |
| --- | --- |
| `aheno setup claude` | Adds a Bash and PowerShell hook to Claude Code settings |
| `aheno setup codex` | Adds a Bash hook to Codex hooks.json, including unified shell execution |
| `aheno setup cursor` | Adds a beforeShellExecution hook to the local Cursor hooks.json |
| `aheno setup guard` | Starts the guard and registers it for your next Windows login |
| `aheno uninstall guard` | Removes this copy's login entry and stops the guard |
| `aheno uninstall codex` | Removes this copy's Codex hook. Use claude or cursor for the others |

Each setup asks in a Windows dialog. Only the person using the PC should answer it.
The hooks apply across projects. Start a new session and check /hooks in Codex or Claude Code.
Codex may need your approval before the hook runs. No administrator rights are required.

The hook reads a shell command without executing it. It recognizes common builds and tests,
including simple cmd and PowerShell invocations. Complex scripts and aliases can hide work.
A heavy command waits up to 30 seconds for CPU, memory or the first manual queue slot.
Two hooks can pass together. Use `aheno run --slots 1` on both commands to serialize them.

## What the guard controls

Only new commands started with `aheno run` while the guard is active are managed.
The dashboard can identify other agents, but their process names never authorize changing them.
A job that cannot join a nested Windows job object continues without CPU control.

The guard checks every half second. At 90% CPU or 85% physical memory use, the wrappers
split a 50% CPU budget across active jobs in the same aheno home. For two jobs
that means 25% each. Windows applies each limit relative to any parent job. CPU pressure clears below 75%,
memory pressure below 80%. After five calm seconds the wrapper removes its cap.
These are experimental thresholds. There is no temperature estimate or memory limit.

If free memory stays at 5% or less for four samples after slowing, the newest of multiple
managed commands can rest for half a second. This affects only the direct child.
A shell's own children may keep working. The optional Windows 11 native process state API
is not a stable Win32 contract. Where unavailable, only the CPU cap applies.

The monitor holds a file open while running. If it exits, each wrapper detects the released
lock and drops its cap. A separate helper clears the cap if the wrapper itself disappears.
Closing the last process state handle releases a pause. Simultaneous loss of the helper
and wrapper can leave a surviving job capped. No job is killed.

## What happened?

Run `aheno` in Windows Terminal for the live view, or `aheno jobs` for one sample.
CPU seconds are cumulative. Private memory includes paged-out bytes. Agents running
inside a generic node or python process can be missed. A parent with an unknown
start time or one newer than its child is ignored.

`aheno log` shows the last 30 events across the current and previous log files.
The PID identifies the aheno wrapper or hook that recorded the event. Windows can
reuse PIDs after exit. Waits include the elapsed time and last reason. The log
omits command text, paths and arguments.
`aheno check --json` reports guard status. Its go or wait decision still uses memory alone.
