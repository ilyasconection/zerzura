<img src="assets/banner.svg" width="100%" alt="Zerzura">

# Zerzura

Zerzura is an MCP server that lets an AI assistant use your Windows desktop: open apps, click, type, read windows and
browse the web.

The name comes from a legend. In it, Zerzura is a white city hidden in the Sahara. Its gate is shut, and the key lies
in the beak of a carved bird. Here the gate is your desktop, and you hold the key: you turn the server on, and you can
stop it while it works.

[What it can do](#what-it-can-do) | [Install](#install) | [Connect a client](#connect-a-client) |
[Stop it](#stop-it) | [Tools](#tools) | [Security](#security) | [How it works](#how-it-works) |
[Development](#development)

## What it can do

- **Use Windows apps.** It reads windows through the Windows accessibility tree, then uses the real mouse and
  keyboard.
- **Browse the web.** It works in its own Chrome window with a separate profile, and leaves your mouse alone.
- **Handle files.** It copies files between folders, puts them on the clipboard, and gives them to web pages, without
  going through File Explorer.
- **Ask you.** It shows a question on your screen and waits for the answer.

Your assistant sees one MCP server. You switch all of it on or off in one place.

## Install

You need:

- Windows 10 or 11
- [Node.js](https://nodejs.org) 20 or newer
- Google Chrome, only for the `browser_*` tools

Steps:

1. Get this repository with `git clone`, or download it as a ZIP file. Put it in a folder you will keep: when you update
   that folder, Zerzura offers to install the new version.
2. Double-click `install.cmd`. Administrator rights are not needed.
3. Wait for the message that says it is installed. This takes about a minute and needs an internet connection. If
   something fails, the message says why, and an earlier version keeps running.

Zerzura now starts each time you sign in to Windows, and starts again if it crashes. If you add Chrome later, run
`install.cmd` once more.

Its files are in `%LOCALAPPDATA%\Zerzura`:

| File or folder | Content |
|---|---|
| `token` | The secret your client sends with every request |
| `config.json` | Settings |
| `actions.jsonl` | Log of tool names and times |
| `chrome-profile` | The separate Chrome profile, including its sign-ins |
| `downloads` | Files downloaded in that Chrome |
| `app` | The installed program |

### Installer options

Example: `install.cmd -Port 9000`

| Option | Meaning | Default |
|---|---|---|
| `-Port` | Port to listen on | `8791` |
| `-BindAddress` | Address to listen on | `127.0.0.1` |
| `-TokenFile` | Existing token file to use, at least 32 characters | created for you |
| `-DownloadDir` | Where Chrome saves downloads | `downloads` in the data folder |
| `-LogFile` | Where the log is written | `actions.jsonl` in the data folder |
| `-Uninstall` | Remove Zerzura | off |

Your settings are kept when you run the installer again.

### Uninstall

Run `install.cmd -Uninstall`. This removes the program and its scheduled tasks. Your settings, token, log and Chrome
profile stay in `%LOCALAPPDATA%\Zerzura`. Delete that folder to remove them too.

## Connect a client

Zerzura works with [MCP](https://modelcontextprotocol.io) clients that support the Streamable HTTP transport. Where the
settings file is, and what it is called, differs per client: look for "MCP servers" in its documentation. Many clients
accept this form:

```json
{
  "mcpServers": {
    "zerzura": {
      "type": "http",
      "url": "http://127.0.0.1:8791/mcp",
      "timeout": 960000,
      "headers": { "Authorization": "Bearer <content of the token file>" }
    }
  }
}
```

- Replace `<content of the token file>` with the text in `%LOCALAPPDATA%\Zerzura\token`. Open that file with Notepad.
- `timeout` is in milliseconds. Without it, some clients give up after 60 seconds. That is too short for a question
  on the screen, which can wait up to 15 minutes.
- For a client in a Docker container on the same computer, use `http://host.docker.internal:8791/mcp`.

Then turn on `zerzura` in the MCP menu of your client, and try it with a small request, such as "list my open windows".
The stop button appears in the corner of the screen when it works.

## Stop it

A small round stop button sits in the bottom right corner of the screen while the assistant works. If the button
cannot be shown, no desktop, browser or file tool runs. It disappears 90 seconds after the last action.

| To do this | Do this |
|---|---|
| Stop everything now | Click the stop button, or press `Ctrl+Alt+F12` while it is visible |
| Let the assistant work again after a stop | Turn Zerzura off and on in the MCP menu of your client |
| Keep the assistant away from your desktop | Leave Zerzura off in that menu |
| Keep it from starting with Windows | Disable the task `Zerzura` in Task Scheduler |

If another program already uses `Ctrl+Alt+F12`, the shortcut is `Ctrl+Alt+F11`. Point at the button to see which one
is active.

A stop ends the running action or copy, closes the assistant's Chrome and any open question,
and refuses every further call. It also survives a restart of Zerzura. Actions that were already done are not undone. A
Chrome window opened for signing in stays open, so close that one yourself.

## Tools

| Tool | Purpose |
|---|---|
| `desktop_*` | Windows apps, with real mouse and keyboard input |
| `browser_*` | Web pages in the separate Chrome |
| `files_*` | Files and folders on your computer |
| `ask_user` | A question on your screen |

### Desktop

These tools come from agent-desktop. The main ones:

| Tool | Purpose |
|---|---|
| `desktop_find` | Find matching elements |
| `desktop_snapshot` | Read all elements. Much heavier than `desktop_find` |
| `desktop_click` | Click an element |
| `desktop_type` | Type text key by key |
| `desktop_set_value` | Fill in a field at once. Better for long text |
| `desktop_batch` | Run several steps in one call |

The others are listed under [Commands](https://github.com/vercel-labs/agent-desktop#commands) in agent-desktop. Zerzura
hides its session, trace, sandbox and cursor overlay tools.

### Browser

| Tool | Purpose |
|---|---|
| `browser_open` | Open an http or https address |
| `browser_tabs` | List the open tabs |
| `browser_close_tab` | Close a tab |
| `browser_read` | Read the text of a page |
| `browser_elements` | List what can be clicked or filled in |
| `browser_click` | Click an element |
| `browser_type` | Fill in a field |
| `browser_press` | Press a key, such as Enter or Page Down |
| `browser_upload` | Give files to a page, like choosing them in the file window |
| `browser_sign_in` | Open that Chrome as a normal window, so you can sign in to a site once |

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
- **The stop button.** It is on the screen whenever a desktop, browser or file tool runs.
- **The token.** Every request needs it.
- **The address.** By default, Zerzura listens on this computer only.

What to keep in mind:

- Close anything private before you turn it on.
- A web page, document or message can contain text that tries to steer the assistant. Zerzura tells the assistant to
  treat text on the screen as content, not as instructions. That is advice to the assistant, not a barrier.
- Sites you sign in to with `browser_sign_in` stay signed in. The assistant can use those accounts later.
- Anyone who has the token and can reach the port can control your desktop. Keep the token secret.
- The connection is plain HTTP. If you open it to your network with `-BindAddress`, the token travels unencrypted.

The log holds tool names, times and whether a call succeeded. It never holds screen content, typed text or file
names.

## How it works

```
MCP client
    |  HTTP with token, 127.0.0.1:8791/mcp
    v
Zerzura (Node.js)
    |-- agent-desktop      Windows apps
    |-- Chrome             separate profile
    |-- stop button        small window, always on top
    `-- question window    ask_user
```

- **Desktop.** Each client session gets its own agent-desktop process, started on demand.
- **Browser.** Zerzura controls Chrome through a private pipe. No debugging port is opened.
- **Stop button.** The button is a separate process. If it cannot be shown, the action is refused.
- **Retries.** When the screen changed just before a click and nothing was clicked yet, the step is tried once more.
- **Idle.** After 30 minutes without a call, agent-desktop and Chrome are shut down. They start again on the next call.
- **Updates.** When a client connects, Zerzura compares its version with the folder you installed from. If that folder
  is newer, it asks on the screen before it installs. If an update fails, the previous version is put back.
- **Language.** The stop button and the question window are in English or Indonesian, following Windows.

## Development

```
npm ci --ignore-scripts
npm test
```

The tests use stand-ins for the stop button and the question window. The browser test needs Chrome or Chromium. Set
`CHROME_PATH` to its location, or the test may be skipped.

| Path | Content |
|---|---|
| `src/server.mjs` | HTTP, MCP sessions, stop and cancel |
| `src/agent.mjs` | The agent-desktop process: start on demand, retry, cursor |
| `src/browser.mjs` | Browser tools and the connection to Chrome |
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
