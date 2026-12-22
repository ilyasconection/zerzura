<img src="assets/banner.svg" width="100%" alt="Zerzura">

# Zerzura

![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-165c61?style=for-the-badge)
![Any MCP client](https://img.shields.io/badge/MCP-any%20client-1d2350?style=for-the-badge)
![Any AI model with tool calling](https://img.shields.io/badge/AI%20model-your%20choice-e2a233?style=for-the-badge)
![Node.js 20 or newer](https://img.shields.io/badge/Node.js-20%2B-b4583a?style=for-the-badge)
![MIT license](https://img.shields.io/badge/license-MIT-165c61?style=for-the-badge)

**Let the AI you already use work in the Windows apps it could never reach.**

Some business apps have no CLI, API or official MCP server, yet the work has to be done in them. An AI assistant can
explain that work, but it cannot do it. Zerzura closes that gap: it is an MCP server that gives the assistant the mouse,
the keyboard and the screen of your Windows desktop. That is real access, so use it with care: you turn it on, and you
can stop it at any time.

<img src="assets/overview.svg" width="100%" alt="Any MCP client connects to Zerzura, which works in Windows apps, your browser, files and on-screen questions">

[What it can do](#what-it-can-do) | [Works with](#works-with-the-ai-you-choose) | [Limits](#limits) |
[Install](#install) | [Connect](#connect-a-client) | [Stop it](#stop-it) | [Tools](#tools) | [Security](#security) |
[How it works](#how-it-works) | [Development](#development)

## What it can do

| | Feature | For example |
|---|---|---|
| **Apps** | Opens apps, reads windows, clicks, types, drags, scrolls, uses menus and shortcuts | Enter orders in an accounting program that has no API |
| **Web** | Works in your own browser, with the sites you are signed in to | Download a report, fill in a form, upload files |
| **Files** | Lists and copies files, and puts them on the clipboard, without File Explorer | Collect files in one folder, paste them into a chat |
| **Several steps at once** | Sends a series of steps in one call, and can stop at the first error | Fill in a whole form in one go |
| **Screen** | Takes screenshots, reads and dismisses notifications, moves and resizes windows | Check the result before it goes on |
| **Clipboard** | Reads and writes the clipboard | Move data from one app to another |
| **Questions** | Shows a question on your screen, or reads it aloud, and waits | "Two customers have this name. Which one?" |
| **Stop** | A stop button on the screen and a keyboard shortcut | Take over at once |

You switch all of it on or off in one place.

## Works with the AI you choose

Zerzura is not tied to an AI provider. It speaks [MCP](https://modelcontextprotocol.io), an open standard, so the choice
of model is up to your client: Claude, GPT, Gemini, or a model on your own computer.

| You need | Details |
|---|---|
| A model with tool calling | Text is enough for most work, because windows are read as text. Screenshots need a model that can see images |
| An MCP client that runs on your side | A desktop app, editor or command line tool that supports Streamable HTTP with a header of your own. For stdio only, use [a bridge](#connect-a-client) |
| A Windows PC to work on | The client itself can run elsewhere |

| Where the client runs | Address to use |
|---|---|
| The same Windows PC | `http://127.0.0.1:8791/mcp` |
| A Docker container on that PC | `http://host.docker.internal:8791/mcp` |
| A virtual machine or another computer | The address of the PC. Install with `-BindAddress`, and read [Security](#security) first |
| A chat website in the cloud | Not possible directly: it cannot reach your PC, and Zerzura should not be put on the internet |

**Tested:** real work with Claude Code; connecting with Codex CLI, Gemini CLI, the official JavaScript and Python MCP
SDKs, and `mcp-remote`. The other settings under [Connect a client](#connect-a-client) follow the documentation of each client.

## Limits

| Zerzura cannot | Why, or what to do |
|---|---|
| Run on macOS or Linux | It controls a Windows desktop only |
| Work while the PC is locked, asleep or signed out | It needs the desktop you see. Keep the PC awake |
| Control apps that run as administrator, or answer a UAC prompt | Windows blocks this. Do that step yourself |
| Use `Ctrl+Alt+Delete` | Windows blocks this too |
| Leave the mouse to you | You share one mouse and keyboard, so let it finish or press stop |
| Read every app equally well | Games, drawing areas and remote sessions show Windows few or no elements. What is left is a screenshot and a click on a position, which is less exact |
| Undo what it did | Check important steps, and have it ask you first |
| Delete files with its file tools | Deliberate. It can still delete in an app, as you can |
| Work on its own | It has no AI model and no schedule. Your client decides what happens and when |

Good to know:

- The first look at a browser window can take 10 to 25 seconds. After that it is faster.
- An action that takes longer than 3 minutes is stopped. A question waits up to 15 minutes.
- One copy holds up to 20,000 files.
- Smart App Control, on some new Windows 11 PCs, can block the desktop engine because it is not signed.
- An AI makes mistakes. Start with work that is easy to check and easy to correct.

## Install

You need:

- Windows 10 (version 1809 or newer) or Windows 11
- [Node.js](https://nodejs.org) 20 or newer

Steps:

1. Get this repository with `git clone`, or download it as a ZIP file. Put it in a folder you will keep: when you update
   that folder, Zerzura offers to install the new version.
2. Double-click `install.cmd`. Administrator rights are not needed.
3. Wait for the message that says it is installed. This takes about a minute and needs an internet connection. If
   something fails, the message says why, and an earlier version keeps running.

Zerzura now starts each time you sign in to Windows, and starts again if it crashes.

Its files are in `%LOCALAPPDATA%\Zerzura`:

| File or folder | Content |
|---|---|
| `token` | The secret your client sends with every request |
| `config.json` | Settings |
| `actions.jsonl` | Log of tool names and times |
| `app` | The installed program |

### Installer options

Example: `install.cmd -Port 9000`

| Option | Meaning | Default |
|---|---|---|
| `-Port` | Port to listen on | `8791` |
| `-BindAddress` | Address to listen on | `127.0.0.1` |
| `-TokenFile` | Existing token file to use, at least 32 characters | created for you |
| `-LogFile` | Where the log is written | `actions.jsonl` in the data folder |
| `-Uninstall` | Remove Zerzura | off |

Your settings are kept when you run the installer again.

### Uninstall

Run `install.cmd -Uninstall`. This removes the program and its scheduled tasks. Your settings, token and log
stay in `%LOCALAPPDATA%\Zerzura`. Delete that folder to remove them too.

## Connect a client

You need the address `http://127.0.0.1:8791/mcp` and your token. The token is the text in `%LOCALAPPDATA%\Zerzura\token`:
open that file with Notepad. Put it where the examples say `YOUR_TOKEN`, and never share or commit a file that holds it.

Many clients accept this form:

```json
{
  "mcpServers": {
    "zerzura": {
      "type": "http",
      "url": "http://127.0.0.1:8791/mcp",
      "timeout": 960000,
      "headers": { "Authorization": "Bearer YOUR_TOKEN" }
    }
  }
}
```

In most clients `timeout` is in milliseconds. Without it, some clients give up after 60 seconds. That is too short for a question on the
screen, which can wait up to 15 minutes.

| Client | What is different |
|---|---|
| Claude Code | Nothing. Use the form above in `.mcp.json` |
| Gemini CLI | `httpUrl` instead of `url`, and no `type` |
| Cline | `"type": "streamableHttp"` |
| LM Studio | No `type` |
| VS Code | `servers` instead of `mcpServers`, in `mcp.json` |
| Zed | `context_servers` instead of `mcpServers`, and no `type` |
| Another client | Look for "MCP servers" in its documentation |

<details>
<summary><b>Codex CLI</b></summary>

In `config.toml`:

```toml
[mcp_servers.zerzura]
url = "http://127.0.0.1:8791/mcp"
http_headers = { "Authorization" = "Bearer YOUR_TOKEN" }
tool_timeout_sec = 960
```

</details>

<details>
<summary><b>opencode</b></summary>

In `opencode.jsonc`:

```json
{
  "mcp": {
    "servers": {
      "zerzura": {
        "type": "remote",
        "url": "http://127.0.0.1:8791/mcp",
        "oauth": false,
        "headers": { "Authorization": "Bearer YOUR_TOKEN" }
      }
    }
  }
}
```

</details>

<details>
<summary><b>Clients that only start local programs (stdio)</b></summary>

Use [mcp-remote](https://www.npmjs.com/package/mcp-remote) as a bridge:

```json
{
  "mcpServers": {
    "zerzura": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "http://127.0.0.1:8791/mcp", "--header", "Authorization:${ZERZURA_AUTH}"],
      "env": { "ZERZURA_AUTH": "Bearer YOUR_TOKEN" }
    }
  }
}
```

</details>

Then turn on `zerzura` in the MCP menu of your client, and try it with a small request, such as "list my open windows".
The stop button appears in the corner of the screen when it works.

## Stop it

A small round stop button sits in the bottom right corner of the screen while the assistant works. If the button
cannot be shown, no desktop or file tool runs. It disappears 90 seconds after the last action.

| To do this | Do this |
|---|---|
| Stop everything now | Click the stop button, or press `Ctrl+Alt+F12` while it is visible |
| Let the assistant work again after a stop | Turn Zerzura off and on in the MCP menu of your client |
| Keep the assistant away from your desktop | Leave Zerzura off in that menu |
| Keep it from starting with Windows | Disable the task `Zerzura` in Task Scheduler |

If another program already uses `Ctrl+Alt+F12`, the shortcut is `Ctrl+Alt+F11`. Point at the button to see which one
is active.

A stop ends the running action or copy, closes any open question, and refuses every further call. It also survives a
restart of Zerzura. Actions that were already done are not undone, and windows the assistant opened stay open.

## Tools

| Tool | Purpose |
|---|---|
| `desktop_*` | Windows apps and web pages, with real mouse and keyboard input |
| `files_*` | Files and folders on your computer |
| `ask_user` | A question on your screen |

### Desktop

More than 50 tools come from agent-desktop. The main ones:

| Tool | Purpose |
|---|---|
| `desktop_find` | Find matching elements |
| `desktop_snapshot` | Read all elements. Much heavier than `desktop_find` |
| `desktop_click` | Click an element |
| `desktop_type` | Type text key by key |
| `desktop_set_value` | Fill in a field at once. Better for long text |
| `desktop_batch` | Run several steps in one call |
| `desktop_screenshot` | Take a picture of a window or a screen |

The others are listed under [Commands](https://github.com/vercel-labs/agent-desktop#commands) in agent-desktop. Zerzura
hides its session, trace, sandbox and cursor overlay tools.

### Web pages

There are no separate browser tools. The assistant works in the browser you already use, in a window of its own, through
the same `desktop_*` tools. To upload a file, it types the path into the file window of the page.

### Files

| Tool | Purpose |
|---|---|
| `files_list` | List a folder, or show the size and date of a file |
| `files_copy` | Copy files or folders into a folder |
| `files_to_clipboard` | Put files on the clipboard, ready to paste with Ctrl+V |

A path can be a full path or start with `Desktop`, `Documents`, `Downloads`, `Pictures`, `Videos` or `Music`, wherever
Windows keeps those folders. An existing file is only replaced when the assistant asks for that explicitly. These tools
never delete anything, and a stopped copy leaves no half files.

If your client runs in a container or a virtual machine, share a folder with Windows. The assistant can then create any
file there, and use these tools to bring it to the right place.

### Questions

`ask_user` shows a question with two to four buttons. It can also show a text field, or read the question aloud if a
matching Windows voice is installed. A closed window or no answer does not count as a yes.

## Security

**There is no filter.** While Zerzura is on, the assistant can do anything you can do on this computer. No app, button
or website is blocked, and Zerzura does not ask before an action. You hold the switch.

What protects you:

- **The switch.** You turn the server on and off in your MCP client.
- **The stop button.** It is on the screen whenever a desktop or file tool runs.
- **The token.** Every request needs it.
- **The address.** By default, Zerzura listens on this computer only.

What to keep in mind:

- Close anything private before you turn it on.
- A web page, document or message can contain text that tries to steer the assistant. Zerzura tells the assistant to
  treat text on the screen as content, not as instructions. That is advice to the assistant, not a barrier.
- The assistant works in your own browser, so it can use every account you are signed in to there.
- Anyone who has the token and can reach the port can control your desktop. Keep the token secret.
- The connection is plain HTTP. If you open it to your network with `-BindAddress`, the token travels unencrypted.

The log holds tool names, times and whether a call succeeded. It never holds screen content, typed text or file
names.

## How it works

The name comes from a legend. In it, Zerzura is a white city hidden in the Sahara. Its gate is shut, and the key lies in
the beak of a carved bird. Here the gate is your desktop, and you hold the key.

```
MCP client
    |  HTTP with token, 127.0.0.1:8791/mcp
    v
Zerzura (Node.js)
    |-- agent-desktop      Windows apps and web pages
    |-- stop button        small window, always on top
    `-- question window    ask_user
```

- **Desktop.** Each client session gets its own agent-desktop process, started on demand.
- **Stop button.** The button is a separate process. If it cannot be shown, the action is refused.
- **Retries.** When the screen changed just before a click and nothing was clicked yet, the step is tried once more.
- **Idle.** After 30 minutes without a call, agent-desktop is shut down. It starts again on the next call.
- **Updates.** When a client connects, Zerzura compares its version with the folder you installed from. If that folder
  is newer, it asks on the screen before it installs. If an update fails, the previous version is put back.
- **Language.** The stop button and the question window are in English or Indonesian, following Windows.

## Development

```
npm ci --ignore-scripts
npm test
```

The tests use stand-ins for the stop button and the question window.

| Path | Content |
|---|---|
| `src/server.mjs` | HTTP, MCP sessions, stop and cancel |
| `src/agent.mjs` | The agent-desktop process: start on demand, retry, cursor |
| `src/files.mjs` | Copying files and the file clipboard |
| `src/ask.mjs`, `src/stop-button.mjs` | Starting and reading the two small windows |
| `src/update.mjs` | Offering a new version |
| `src/config.mjs`, `src/strings.mjs`, `src/log.mjs` | Settings, texts and log |
| `windows/` | Installer, the two windows, and the file clipboard |
| `tests/` | Tests |

To release a change, raise `version` in `package.json`. The next time a client connects,
an installed copy sees the higher version in its source folder and offers the update.

## Credits

Desktop control is done by [agent-desktop](https://github.com/vercel-labs/agent-desktop) from Vercel Labs, an engine
written in Rust and licensed under Apache-2.0. The installer downloads it from npm. It is not part of this repository.

## License

[MIT](LICENSE)
