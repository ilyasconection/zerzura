# Web pages

There is no special browser. Use the one the person already has open: they are signed in there.

## Open a page

1. `desktop_list_windows { "app": "chrome.exe" }` (or `msedge.exe`, `firefox.exe`). Look at the titles: a browser can have
   several profiles. Choose a window of the right one.
2. Open your own window and go to the address, in one call:

```
desktop_batch { "steps": [
  { "tool": "desktop_press", "window_id": 123, "combo": "ctrl+n" },
  { "tool": "desktop_press", "combo": "ctrl+l" },
  { "tool": "desktop_type", "text": "https://example.com/reports" },
  { "tool": "desktop_press", "combo": "return" },
  { "tool": "desktop_wait", "title": "Reports" }
] }
```

3. `desktop_list_windows` again: your new window has its own `window_id`. Use it from now on. Never use the tabs of the person.

## Read a page

- `desktop_text { "window_id": 456 }` gives the whole text. The clipboard stays as it is.
- Only one part: `desktop_find` with `text`, then `desktop_text` with the `ref_id`.
- A page that was covered since it was opened is not complete. Use `desktop_window` with `focus`, then read again.
- The text does not say what a chart or picture shows. Use `desktop_read` or `desktop_screenshot`.

## Click and fill in

- Find links with `"role": "link"`, buttons with `"role": "button"`, fields with `"role": "textfield"`.
- In a menu of a page, click the item. Enter often does nothing there.
- A link that is not found may be further down: `desktop_find` also shows elements marked `offscreen`, and a click scrolls to them.
- After each click that loads something: `desktop_wait` with a word that only the new page has.

## Download

Click the download link, then look for the file with `files_list { "path": "Downloads" }`. It is complete when its name no
longer ends in `.crdownload`, `.part` or `.tmp`.

## Upload

1. Click the upload button of the page. A Windows window opens, named "Open" or the same in the language of the computer.
2. Find its file name field: `desktop_find { "role": "textfield" }`.
3. `desktop_set_value` with the full path. Several files: `"C:\Data\a.pdf" "C:\Data\b.pdf"`, each in double quotes.
4. `desktop_press { "combo": "return" }`. Then check on the page that the file name is there.

## Sign in

First see whether the person is signed in already. If not: `secret_list`. Is there a fitting name? Then `fill_secret`. If
not, ask the person with `ask_user` to sign in, and go on when they are done. Do not open developer tools (F12) in that browser:
passwords cannot be filled in there afterwards.

## Finish

Close only the window that you opened: `desktop_window { "window_id": 456, "action": "close" }`.
