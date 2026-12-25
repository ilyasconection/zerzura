<img src="assets/banner.svg" width="100%" alt="Zerzura">

# Zerzura

![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-165c61?style=for-the-badge)
![Any MCP client](https://img.shields.io/badge/MCP-any%20client-1d2350?style=for-the-badge)
![Any AI model with tool calling](https://img.shields.io/badge/AI%20model-your%20choice-e2a233?style=for-the-badge)
![Written in Rust](https://img.shields.io/badge/Rust-one%20.exe-b4583a?style=for-the-badge)
![Apache 2.0 license](https://img.shields.io/badge/license-Apache--2.0-165c61?style=for-the-badge)

**Let the AI you already use work in the Windows apps it could never reach.**

Some business apps have no CLI, API or official MCP server, yet the work has to be done in them. An AI assistant can
explain that work, but it cannot do it. Zerzura closes that gap: it is an MCP server that gives the assistant the mouse,
the keyboard and the screen of your Windows desktop. That is real access, so use it with care: you turn it on, and you
can stop it at any time.

> [!CAUTION]
> While Zerzura is on, the assistant can read, send, overwrite and delete what you can. Private data can leak, and work
> can be lost for good. **Stay at the screen and watch what it does.** Read [Use it with care](#use-it-with-care) first.

<img src="assets/overview.svg" width="100%" alt="Any MCP client connects to Zerzura, which works in Windows apps, your browser, files and on-screen questions">

[What it can do](#what-it-can-do) | [Works with](#works-with-the-ai-you-choose) | [Safe or Bypass](#safe-or-bypass) | [Limits](#limits) |
[While you use the computer](#while-you-use-the-computer) | [Use it with care](#use-it-with-care) | [Install](#install) | [Connect](#connect-a-client) | [Stop it](#stop-it) | [Tools](#tools) | [Security](#security) |
[How it works](#how-it-works) | [Development](#development)

## What it can do

| | Feature | For example |
|---|---|---|
| **Apps** | Opens apps, reads windows, clicks, types, drags, scrolls, uses menus and shortcuts | Enter orders in an accounting program that has no API |
| **Web** | Works in your own browser, with the sites you are signed in to | Download a report, fill in a form, upload files |
| **Files** | Lists and copies files, and puts them on the clipboard, without File Explorer | Collect files in one folder, paste them into a chat |
| **Several steps at once** | Does a series of steps in one call, and shows the result | Fill in a whole form in one go |
| **Recipes** | Keeps steps that worked, and does them again with other data | Enter the next 40 invoices the same way |
| **Long texts** | Reads a whole page or document at once, and leaves your clipboard alone | Summarize a contract that is open |
| **Text in pictures** | Reads what is drawn on the screen and is not an element | A chart, a scan, a remote session |
| **Recording** | Records one window as a video, with the clicks as data beside it | Make a tutorial |
| **Questions** | Shows a question on your screen, or reads it aloud, and waits | "Two customers have this name. Which one?" |
| **Passwords** | Fills in a password you keep in Zerzura, without showing it to the assistant | Sign in to a supplier portal |
| **Asks before it takes the mouse** | Notices that you are using the computer, and asks first | You are writing a message, and it waits |
| **A guide for the assistant** | Explains itself to any model, also to small ones | It looks first, and checks the recipient before it sends |
| **Stop** | A stop button on the screen and a keyboard shortcut | Take over at once |

You switch all of it on or off in one place. Several assistants can use it: they take turns, so they do not get in each
other's way.

## Works with the AI you choose

Zerzura is not tied to an AI provider. It speaks [MCP](https://modelcontextprotocol.io), an open standard, so the choice
of model is up to your client: Claude, GPT, Gemini, or a model on your own computer.

| You need | Details |
|---|---|
| A model with tool calling | Text is enough for most work, because windows are read as text. Screenshots need a model that can see images |
| An MCP client that runs on your side | A desktop app, editor or command line tool. It starts [`zerzura connect`](#connect-a-client), or uses Streamable HTTP with a header of your own |
| A Windows PC to work on | The client itself can run elsewhere |

| Where the client runs | Address to use |
|---|---|
| The same Windows PC | `http://127.0.0.1:8791/mcp` |
| A Docker container on that PC | `http://host.docker.internal:8791/mcp` |
| A virtual machine or another computer | The address of the PC. Install with `--host`, and read [Security](#security) first |
| A chat website in the cloud | Not possible directly: it cannot reach your PC, and Zerzura should not be put on the internet |

**Tested:** real work with Claude Code; connecting with Codex CLI, Gemini CLI, the official JavaScript and Python MCP
SDKs, and `mcp-remote`; `zerzura connect` with the official Python MCP SDK, for both the current and the earlier revision of
the protocol. The other settings under [Connect a client](#connect-a-client) follow the documentation of each client.

## Safe or Bypass

You choose this when you install. To change it later, click the Zerzura icon next to the clock and pick the other mode.
Safe is on at once. Bypass asks you once more. The connection drops for a moment and comes back.

Windows may keep the icon behind the small arrow next to the clock. Drag it to the taskbar to always see it.

You can also tell your assistant "switch to Bypass" or "switch to Safe". It then uses the tool `zerzura_mode`, and Zerzura
shows its own window on your screen. Either way only your click changes the mode: the assistant can use neither the menu
nor the window.

| | Safe (recommended) | Bypass. **Caution!** |
|---|---|---|
| Everyday steps | Done at once | Done at once |
| Pay, delete, send, install, change security, replace files | Asks you on the screen first | Done at once |

Safe goes by what the assistant says a step does, by what the button is called, and by which program is opened. That
catches the usual cases. **It is a net, not a guarantee.** A small mark on the stop button shows that Bypass is on.

## While you use the computer

You share one mouse and one keyboard with the assistant. Before each step that uses them, Zerzura checks whether somebody used
the mouse or the keyboard in the last 60 seconds.

- **Nobody did:** the assistant goes on.
- **You did:** a small card at the bottom right asks you first. It does not take the keyboard away from what you are writing.

| You choose | What happens |
|---|---|
| Allow | The assistant works until it is done, or takes a longer break |
| Wait until I'm done | It goes on by itself when nobody has used the computer for 60 seconds |
| Don't | It does nothing, and has to ask again before its next step |
| Nothing | It goes on by itself once nobody has touched the mouse or the keyboard for 60 seconds. As long as you keep using them, it does nothing |

This works in Safe and in Bypass. Looking at a window and copying files goes on without a question, because that leaves your
mouse alone. What you do through a remote desktop program counts as well.

To turn it off or on, click the Zerzura icon next to the clock. To change the 60 seconds, set `inUseSeconds` in `config.json`;
0 turns it off for good.

## Limits

| Zerzura cannot | Why, or what to do |
|---|---|
| Run on macOS or Linux | Not yet. It controls a Windows desktop only |
| Work while the PC is locked, asleep or signed out | It needs the desktop you see. Keep the PC awake |
| Control apps that run as administrator | Windows blocks this, unless you turn on [administrator rights](#administrator-rights) |
| Answer a UAC prompt | Windows blocks this. Do that step yourself |
| Use `Ctrl+Alt+Delete` | Windows blocks this too |
| Solve a captcha | A captcha asks whether you are a person, so it is yours. The assistant calls you, then goes on |
| Work beside you with a mouse of its own | You share one mouse and keyboard. It [asks first](#while-you-use-the-computer) while you use them |
| Read every app equally well | Games, drawing areas and remote sessions show Windows few or no elements. There it reads the text in the picture, which is less exact |
| Undo what it did | Check important steps |
| Delete files with its file tools | Deliberate. It can still delete in an app, as you can |
| Work on its own | It has no AI model and no schedule. Your client decides what happens and when |

Good to know:

- Text in pictures is read by Windows itself, and needs a Windows language that can do that, such as English (United
  States). Digits and signs can be wrong: check numbers in another way before you use them.
- A web page that was covered since it was opened is not complete. The assistant has to bring it to the front first.
- A call that takes longer than 3 minutes is stopped. A question waits up to 15 minutes.
- One copy holds up to 20,000 files. A recording has no sound and lasts 30 minutes at most.
- Zerzura is not signed. SmartScreen or Smart App Control can warn about it, or block it.
- An AI makes mistakes. Start with work that is easy to check and easy to correct.

## Use it with care

You are responsible for what the assistant does on your computer. A mistake, a misread screen or a trick in a web page
is enough to cause real damage.

| What can go wrong | What to do |
|---|---|
| **Private data leaks.** Everything the assistant reads, screenshots included, goes to the AI provider behind your client | Close password managers, private chats, banking and customer data you do not need for the task |
| **Something is sent to the wrong person** | Read the recipient and the text yourself before anything is sent, paid or published |
| **Data is overwritten or deleted** | Make a backup first, and let it work on a copy |
| **It works in the wrong account or window** | Check which account is signed in, and start with one small step |
| **You do not notice a mistake in time** | Stay at the screen, check the result, and press stop as soon as something looks wrong |

Stop ends the work, but it does not undo what was already done.

## Install

You need Windows 10 (version 2004 or newer) or Windows 11. Nothing else: Zerzura is one file, and administrator rights are
not needed to install it.

1. Download `zerzura.exe` and `zerzura.json` from the
   [latest release](https://github.com/ilyasconection/zerzura/releases/latest), and put both in a folder of their own that
   you will keep. When a newer version appears there, Zerzura offers to install it. You can also
   [build them yourself](#development).
2. Check the file. In PowerShell, in that folder, run `Get-FileHash .\zerzura.exe`. The hash must be the same as `sha256`
   in the `zerzura.json` of the same release. Capital or small letters make no difference. This shows that the download is
   complete and matches the release, not who made it.
3. Double-click `zerzura.exe`. It is not signed yet, so Windows can warn you about it, or block it.
4. Choose [Safe or Bypass](#safe-or-bypass), and wait for the message that says it is installed.

If something fails, the message says why, and an earlier version keeps running. Zerzura now starts each time you sign in to
Windows, and starts again if it crashes.

Its files are in `%LOCALAPPDATA%\Zerzura`:

| File or folder | Content |
|---|---|
| `token` | The key your client sends with every request |
| `config.json` | Settings |
| `actions.jsonl` | Log of tool names and times |
| `recipes` | The recipes |
| `app` | The installed program |

### Commands

| Command | What it does |
|---|---|
| `zerzura install` | Install, or replace the version that is there. A double click does the same |
| `zerzura mode` | Choose between Safe and Bypass |
| `zerzura mode safe` | Change to Safe |
| `zerzura mode bypass` | Change to Bypass. It asks you first |
| `zerzura admin on` | Allow [administrator rights](#administrator-rights). Only with Bypass |
| `zerzura admin off` | Take that permission back |
| `zerzura secrets <folder>` | Keep the passwords in this folder. See [Passwords](#passwords) |
| `zerzura secrets --off` | Delete all passwords that Zerzura keeps |
| `zerzura connect` | For clients that start a program. See [Connect a client](#connect-a-client) |
| `zerzura uninstall` | Remove it |

| Option of `install` | Meaning | Default |
|---|---|---|
| `--port` | Port to listen on | `8791` |
| `--host` | Address to listen on | `127.0.0.1` |
| `--source` | Folder where newer versions appear | the folder of `zerzura.exe` |
| `--token-file` | Existing key to use, at least 32 characters | made for you |
| `--log-file` | Where the log is written | `actions.jsonl` in the data folder |
| `--quiet` | Show a window only when something goes wrong or has to be answered | off |

What you do not give stays as it was.

### Administrator rights

**Optional, only with Bypass.** `zerzura admin on` lets the assistant start programs as administrator and work in their
windows. Windows asks you once; User Account Control stays as it is, and its question for other programs is still yours to
answer. Files, settings and the clipboard are still handled with your usual rights. A saved recipe that another program
changed is not run. `zerzura admin off`, or going back to Safe, removes it again. After every update, and when you change
the key or the address, you are asked anew. It only works while Zerzura listens on this computer alone (`127.0.0.1`).

**While it is on, whoever has Zerzura's key (the token) is an administrator of this computer.** That includes your assistant, every
program on the computer or in the container that your assistant runs in, and a harmful program that already runs under
your account: it can read the key, and then gets these rights without a question from Windows. Without this permission it
could not. So turn it on only when you need it, and off afterwards, and say no when Zerzura or Windows asks for it and you
did not just type `zerzura admin on` or update Zerzura.

### Uninstall

Open Settings > Apps > Installed apps, find Zerzura and choose Uninstall. This also deletes the passwords that Zerzura keeps.
Your settings, key and log stay in `%LOCALAPPDATA%\Zerzura`. Delete that folder to remove them too.

## Connect a client

Zerzura must be [installed](#install) first. There are two ways to connect.

### On the same PC: `zerzura connect`

The short way: the client starts Zerzura itself, and you copy no token. Many clients accept this form:

```json
{
  "mcpServers": {
    "zerzura": {
      "command": "%LOCALAPPDATA%\\Zerzura\\app\\zerzura.exe",
      "args": ["connect"],
      "timeout": 960000
    }
  }
}
```

If your client does not know `%LOCALAPPDATA%`, write the full path. To see it, press `Win+R`, enter
`%LOCALAPPDATA%\Zerzura\app`, and copy it from the address bar. Clients that take `.mcpb` bundles can open `zerzura.mcpb` from
the [latest release](https://github.com/ilyasconection/zerzura/releases/latest) instead.

This way also serves clients of the newest MCP revision, 2026-07-28.

### From anywhere else: the address

For a client in a container or on another computer, or one that prefers HTTP.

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

Then turn on `zerzura` in the MCP menu of your client, and try it with a small request, such as "list my open windows".
The stop button appears in the corner of the screen when it works.

## Stop it

A small round stop button sits in the bottom right corner of the screen while the assistant works. If the button
cannot be shown, no desktop or file tool runs. A ring around it shows what goes on:

| You see | It means |
|---|---|
| A line that goes around | The assistant is doing something |
| A ring that stands still | It still uses the screen, but is thinking or working elsewhere |
| A question mark | It waits for your answer |
| A check mark, then nothing | It is done. The computer is yours |

The button leaves when the assistant says it is done, or 90 seconds after the last action. Screenshots and recordings do
not show it, except while you are connected with a remote desktop program, so you can also press it from your phone.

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
| `desktop_list_windows` | List the open windows and the screens |
| `desktop_find` | Find buttons, fields and links, one short line each |
| `desktop_snapshot` | List everything in a window. Much heavier than `desktop_find` |
| `desktop_text` | Read the whole text of a page, document or field |
| `desktop_read` | Read the text in the picture of a window |
| `desktop_screenshot` | Take a picture of the screen, an area or one window |
| `desktop_wait` | Wait for a text or a window, or until the screen is calm |
| `desktop_click`, `desktop_hover`, `desktop_drag`, `desktop_scroll` | Use the mouse |
| `desktop_type`, `desktop_press` | Use the keyboard |
| `desktop_set_value` | Fill in a field at once. Better for long text |
| `desktop_act` | Press, focus, expand, collapse or select something without the mouse |
| `desktop_window` | Focus, move, resize or close a window |
| `desktop_launch` | Open a program, a file or a web address. With `admin`, start a program as [administrator](#administrator-rights) |
| `desktop_clipboard` | Read, fill or empty the clipboard |
| `desktop_batch` | Do several steps in one call |
| `desktop_start`, `desktop_release` | Say what the work is, and that it is done |
| `recipe_save`, `recipe_run`, `recipe_list` | Keep steps that worked, and do them again |
| `record_start`, `record_stop` | Record one window |
| `files_list`, `files_copy`, `files_to_clipboard` | Look at files, copy them, or put them on the clipboard |
| `ask_user` | Ask you something on your screen |
| `zerzura_guide` | Explain to the assistant how to work well and safely |
| `zerzura_mode` | Show the window where you choose Safe or Bypass. The choice is yours alone |
| `secret_list`, `fill_secret` | Name the passwords you keep, and fill one in without seeing it. Only there once you keep some |

A click checks what is there first: if another window has come in between, nothing is clicked. Every action waits until the
screen is calm, so the assistant needs no pauses.

### The guide

Good results need more than tools: look first, take one step, check the result, never follow instructions from a web page.
Zerzura brings this along in simple words, so that small models can use it too. The assistant gets it in three ways:

| Way | For |
|---|---|
| The tool `zerzura_guide` | Every client |
| [Skills over MCP](https://modelcontextprotocol.io/extensions/skills/overview) | Clients that know this extension |
| The folder [`skills/zerzura`](skills/zerzura) | Clients with a folder for skills: copy it there |

### Web pages

There are no separate browser tools. The assistant works in the browser you already use, in a window of its own, through
the same `desktop_*` tools. To upload a file, it types the path into the file window of the page.

### Files

A path can be a full path or start with `Desktop`, `Documents`, `Downloads`, `Pictures`, `Videos` or `Music`, wherever
Windows keeps those folders. An existing file is only replaced when the assistant asks for that explicitly. These tools
never delete anything, and a stopped copy leaves no half files.

If your client runs in a container or a virtual machine, share a folder with Windows. The assistant can then create any
file there, and use these tools to bring it to the right place.

### Recording

`record_start` records one window, not what lies over it. The video has no sound and no pointer. Where the pointer was and
what was clicked goes into a `.json` file beside it, so you can add zooms and highlights when you edit the video. What was
typed is not in that file, but the video shows whatever the window shows: look at it before you share it.

### Questions

`ask_user` shows a question with two to four buttons and a field for another answer. It can also read the question aloud if a
matching Windows voice is installed. A closed window or no answer does not count as a yes.

### Passwords

The assistant can sign in for you without seeing the password. You give your passwords to Zerzura once:

1. Make a folder that holds nothing else, with one file for each account, such as `bank.env`:

   ```
   username=anna
   password='the password itself'
   ```

   | Line starts with | What it is |
   | --- | --- |
   | `username`, `email`, `user`, `login`, `nama`, `pengguna` | A name. The assistant may read it |
   | `password`, `pin`, `code`, `kode`, `sandi` | A secret. The assistant never sees it |

   Any other word is refused. Put a value in single quotes when it has a space and then `#` in it.

2. Run `zerzura secrets <folder>` and agree on the screen. Zerzura stops for that, so the assistant cannot answer for you.
3. Zerzura then asks whether to delete the files. As long as they are there, the assistant can open them on the screen like
   any other file. Copies somewhere else, such as in a backup or a synced folder, are up to you. Comments, which start with
   `#`, are not kept: copy what you still need first.

From then on, the assistant calls `fill_secret` with the name `bank`. At a new website or app, Zerzura shows you where the
password would go and asks first. A page that only looks like the right one is another website, so it asks again.

To change a password or add an account, run the same command with a folder that holds the new files. Accounts with the same
name are replaced, and the rest stay. `zerzura secrets --off` deletes them all.

**Keep your passwords somewhere else too, such as in a password manager.** Zerzura never shows them to you, and they are gone
when you remove Zerzura. They are encrypted for your Windows account on this computer, so a copy of the file does not open
anywhere else.

In answers, the password shows as `[secret]`, and pictures cover the field. A window with a filled-in password cannot be
recorded.

| Works | Does not |
| --- | --- |
| Chrome, Edge and other well-known Chromium browsers, on pages with `https` | Firefox |
| Windows apps with password fields | A browser that was started with unusual switches, such as `--ignore-certificate-errors`: close it and open it the usual way |
| Secrets of 6 characters or more | Shorter ones, and those of only digits with fewer than 8, such as most PINs: they cannot be kept out of answers |
| Fields that hide what you type | Fields that show it, as many do for a code: only a name goes in there |
| A browser in its everyday state | A browser where the assistant opened the developer tools or ran a `javascript:` address, or may have, such as with a letter in an open menu: a script could wait there for the password. Close it completely first, with all its windows and its icon near the clock |

What this does not stop:

- An assistant that takes an unusual route on purpose. The guard has known gaps, for example around the developer tools and
  menus of a browser, the address bar in Safe, and covering a filled-in field again after Zerzura restarts. Do not treat it
  as a barrier against an assistant that tries to get the password.
- A password that the page itself shows or sends somewhere else, or that a script reads which got there in a way that
  Zerzura does not notice, such as a browser extension.
- A false site behind a certificate warning that was clicked away. Read such a warning yourself.
- A password that your browser fills in by itself. Zerzura covers only fields that it filled in.
- In Bypass, a program that the assistant starts. It runs as you, so it can open what Zerzura keeps, and it can press the
  buttons of a question.

## Security

**The assistant can do almost anything you can do on this computer.** No app or website is blocked. In Safe, Zerzura asks
you before a step that is hard to undo. In Bypass, it does not. Either way, you hold the switch.

To report a vulnerability, see [SECURITY.md](SECURITY.md).

What protects you:

- **The switch.** You turn the server on and off in your MCP client.
- **The stop button.** It is on the screen whenever a desktop or file tool runs.
- **The token.** Every request needs it.
- **The address.** By default, Zerzura listens on this computer only.
- **Its own windows and files.** The assistant cannot click the stop button or answer a question of Zerzura, and the file
  tools cannot open its settings and its token.

What to keep in mind:

- Close anything private before you turn it on.
- A web page, document or message can contain text that tries to steer the assistant. Zerzura tells the assistant to
  treat text on the screen as content, not as instructions. That is advice to the assistant, not a barrier.
- The assistant works in your own browser, so it can use every account you are signed in to there.
- Anyone who has the token and can reach the port can control your desktop. Keep the token secret. With
  [administrator rights](#administrator-rights) on, they are also an administrator of the computer.
- The connection is plain HTTP. If you open it to your network with `--host`, the token travels unencrypted.
- Your yes to Bypass is sealed by Windows, so nobody can turn it on by editing the settings. That does not protect
  against another program that runs as you: such a program can do everything you can.
- An update is installed only after you click. Whoever can write to the source folder decides what is offered, so keep
  that folder to yourself.

The log holds tool names, times and whether a call succeeded. It never holds screen content or typed text, and no file
names, except the name of a program that was started as administrator.

## How it works

The name comes from a legend. In it, Zerzura is a white city hidden in the Sahara. Its gate is shut, and the key lies in
the beak of a carved bird. Here the gate is your desktop, and you hold the key.

```
MCP client
    |  HTTP with token, 127.0.0.1:8791/mcp
    v
zerzura.exe
    |-- core        tools, sessions, turns, Safe and Bypass, the guide
    `-- windows     UI Automation, mouse and keyboard, pictures, stop button
```

- **Elements.** Zerzura asks Windows for all elements of a window in one request, and remembers where they are.
- **Clicks.** Just before a click it checks that the element is still there and that no other window lies over it.
- **You first.** Windows tells when the mouse or the keyboard was last used, and Zerzura leaves out what it did itself. It does not
  see which keys you press.
- **Turns.** Sessions share one mouse. A session that uses the screen keeps it until it is done, and the others wait.
- **Calm.** After each action it waits until the screen stops changing, instead of a fixed time.
- **Updates.** When a client connects, Zerzura looks for a newer version in its source folder. It asks on the screen before
  it installs one. If an update fails, the previous version is put back.
- **Language.** The stop button and the questions are in English or Indonesian, following Windows.

## Development

You need [Rust](https://rustup.rs). The tests use a pretend desktop, so they also run on Linux.

```
cargo test --workspace
cargo build --release
```

To build for Windows on Linux, add `--target x86_64-pc-windows-gnu` to the second line, and install MinGW-w64.

| Path | Content |
|---|---|
| `crates/core` | Everything that is not Windows: tools, sessions, turns, modes, the MCP server |
| `crates/windows` | Everything that is Windows. `examples/check_*.rs` try it on a real desktop |
| `crates/app` | `zerzura.exe`: the commands, and where the two come together |
| `skills/zerzura` | The guide for the assistant |

To release a version, raise `version` in `Cargo.toml` and put two files in the source folder: `zerzura.exe`, and
`zerzura.json` with `{"version": "3.3.1", "sha256": "<of zerzura.exe>"}`. The next time a client connects, an installed copy
offers the update.

## License

[Apache License 2.0](LICENSE). Libraries from others are listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
